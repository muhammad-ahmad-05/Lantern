//! Web tools: private search, image search and page/image/PDF fetching.
//! All traffic goes through `net::Net::fetch`.

use crate::net::Net;
use crate::tools::{html_to_text, NewMedia, ToolOutput};
use image::{DynamicImage, ImageFormat, ImageReader, Limits};
use serde_json::Value;
use std::io::Cursor;
use url::Url;

pub const WEB_TOOLS: &[&str] = &["web_search", "image_search", "fetch_url", "video_search"];

const MAX_IMAGE_BYTES: usize = 8 * 1_048_576;
const MAX_DOC_BYTES: usize = 12 * 1_048_576;
/// Images are stored at most this many pixels wide/tall.
const STORE_MAX_SIDE: u32 = 1280;

pub fn is_web_tool(name: &str) -> bool {
    WEB_TOOLS.contains(&name)
}

fn one_line(s: &str, max: usize) -> String {
    let flat = s.split_whitespace().collect::<Vec<_>>().join(" ");
    if flat.chars().count() <= max {
        return flat;
    }
    let mut t: String = flat.chars().take(max - 1).collect();
    t.push('…');
    t
}

fn api(base: &str, params: &[(&str, &str)]) -> String {
    let mut u = Url::parse(base).expect("static url");
    u.query_pairs_mut().extend_pairs(params);
    u.to_string()
}

// ---------------------------------------------------------------- text search

/// DuckDuckGo's own Tor onion service: the request never leaves the Tor network.
const DDG_ONION: &str = "duckduckgogg42xjoc72x3sjasowoarfbgcmvfimaftt6twagswzczad.onion";

struct Hit {
    title: String,
    url: String,
    snippet: String,
}

/// What kind of sources suit a search, chosen by the model or guessed from the query.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Focus {
    General,
    Science,
    Code,
    News,
}

impl Focus {
    pub fn parse(given: Option<&str>, query: &str) -> Self {
        match given.map(|s| s.trim().to_lowercase()).as_deref() {
            Some("science" | "research" | "academic" | "scientific") => Focus::Science,
            Some("code" | "coding" | "programming" | "software") => Focus::Code,
            Some("news" | "current events") => Focus::News,
            Some("general" | "web") => Focus::General,
            _ => Self::guess(query),
        }
    }

    /// The focus whose telltale words appear most in the query.
    fn guess(query: &str) -> Self {
        const CODE: &[&str] = &[
            "code", "error", "exception", "compile", "compiler", "function", "api", "library", "crate", "package",
            "rust", "python", "javascript", "typescript", "java", "c++", "c#", "golang", "sql", "regex", "npm",
            "pip", "cargo", "syntax", "bug", "debug", "git", "docker", "kubernetes", "powershell", "bash", "linux",
            "framework", "stack", "trace", "segfault", "async", "struct", "class", "method", "html", "css", "react",
        ];
        const SCIENCE: &[&str] = &[
            "study", "studies", "paper", "papers", "research", "journal", "evidence", "protein", "gene", "genes",
            "dna", "quantum", "theory", "clinical", "trial", "molecule", "physics", "chemistry", "biology",
            "neuroscience", "hypothesis", "experiment", "enzyme", "cell", "cells", "species", "climate", "particle",
            "theorem", "proof", "statistics", "meta-analysis", "peer-reviewed", "mechanism", "cancer", "vaccine",
        ];
        const NEWS: &[&str] = &["news", "latest", "today", "yesterday", "breaking", "announced", "election", "headlines"];
        let words: Vec<String> = query.split_whitespace().map(|w| w.to_lowercase().trim_matches(|c: char| !c.is_alphanumeric() && c != '+' && c != '#').to_string()).collect();
        let count = |list: &[&str]| words.iter().filter(|w| list.contains(&w.as_str())).count();
        let scores = [(Focus::Code, count(CODE)), (Focus::Science, count(SCIENCE)), (Focus::News, count(NEWS))];
        scores.into_iter().filter(|(_, n)| *n > 0).max_by_key(|(_, n)| *n).map(|(f, _)| f).unwrap_or(Focus::General)
    }

    fn label(self) -> &'static str {
        match self {
            Focus::General => "general",
            Focus::Science => "science",
            Focus::Code => "code",
            Focus::News => "news",
        }
    }
}

/// How much adult content the search engines may return.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Safe {
    Strict,
    Moderate,
    Off,
}

impl Safe {
    pub fn parse(s: &str) -> Self {
        match s {
            "strict" => Safe::Strict,
            "off" => Safe::Off,
            _ => Safe::Moderate,
        }
    }

    /// DuckDuckGo's own setting: 1 strict, -1 moderate, -2 off.
    fn ddg(self) -> &'static str {
        match self {
            Safe::Strict => "1",
            Safe::Moderate => "-1",
            Safe::Off => "-2",
        }
    }

    /// With the adult filter off, anything that could involve minors is refused.
    fn check(self, query: &str) -> Result<(), String> {
        const MINORS: &[&str] = &[
            "child", "children", "kid", "kids", "minor", "minors", "teen", "teens", "teenage", "teenager", "underage",
            "preteen", "schoolgirl", "schoolboy", "toddler", "baby", "infant", "loli", "shota", "young",
        ];
        if self == Safe::Off {
            let hit = query.split(|c: char| !c.is_alphanumeric()).any(|w| MINORS.contains(&w.to_lowercase().as_str()));
            if hit {
                return Err("This search mentions children while safe search is off, so it was not run. \
                            Turn safe search on (Settings > Browsing behaviour) to search for this."
                    .into());
            }
        }
        Ok(())
    }
}

/// The first of the user's blocked terms found in `text` as whole words, ignoring case.
pub fn blocked_term<'a>(blocked: &'a [String], text: &str) -> Option<&'a str> {
    let hay = text.to_lowercase();
    blocked.iter().map(|t| t.trim()).filter(|t| !t.is_empty()).find(|term| {
        let needle = term.to_lowercase();
        hay.match_indices(&needle).any(|(i, m)| {
            let before = hay[..i].chars().next_back().map(|c| !c.is_alphanumeric()).unwrap_or(true);
            let after = hay[i + m.len()..].chars().next().map(|c| !c.is_alphanumeric()).unwrap_or(true);
            before && after
        })
    })
}

/// Refuses a search containing one of the user's blocked terms.
fn check_blocked(blocked: &[String], query: &str) -> Result<(), String> {
    match blocked_term(blocked, query) {
        Some(t) => Err(format!(
            "This search contains \"{t}\", which is on the blocked search terms list (Settings > Browsing behaviour), so it was not run."
        )),
        None => Ok(()),
    }
}

/// Searches the web, plus specialist sources for the focus (research papers and
/// science forums, programming Q&A and code, or recent news). All sources run at
/// once; ones that are slow are skipped.
pub fn web_search(net: &Net, query: &str, limit: usize, focus: Focus, safe: Safe, blocked: &[String]) -> Result<String, String> {
    let q = query.trim();
    if q.is_empty() {
        return Err("Empty search query.".into());
    }
    safe.check(q)?;
    check_blocked(blocked, q)?;
    let limit = limit.clamp(1, 10);
    let mut jobs: Vec<Job<(String, Result<Vec<Hit>, String>)>> = Vec::new();
    let (n, v) = (net.clone(), q.to_string());
    jobs.push(Box::new(move || general_hits(&n, &v, focus, safe)));
    match focus {
        Focus::Science => {
            let (n, v) = (net.clone(), q.to_string());
            jobs.push(Box::new(move || ("Research papers (OpenAlex)".into(), openalex_hits(&n, &v))));
            if let Some(site) = science_forum(q) {
                let (n, v) = (net.clone(), q.to_string());
                jobs.push(Box::new(move || (format!("Q&A forum ({site}.stackexchange.com)"), stackexchange_hits(&n, &v, site))));
            }
        }
        Focus::Code => {
            let (n, v) = (net.clone(), q.to_string());
            jobs.push(Box::new(move || ("Programming Q&A (Stack Overflow)".into(), stackexchange_hits(&n, &v, "stackoverflow"))));
            let (n, v) = (net.clone(), q.to_string());
            jobs.push(Box::new(move || ("Code repositories (GitHub)".into(), github_hits(&n, &v))));
        }
        Focus::General | Focus::News => {}
    }
    let results = gather(jobs, SEARCH_DEADLINE, SEARCH_PATIENCE);
    let mut sections: Vec<(String, Vec<Hit>)> = Vec::new();
    let mut failures = Vec::new();
    for r in results {
        let r = r.map(|(name, res)| {
            let res = res.map(|mut hits| {
                hits.retain(|h| blocked_term(blocked, &format!("{} {} {}", h.title, h.snippet, h.url)).is_none());
                hits
            });
            (name, res)
        });
        match r {
            Some((name, Ok(hits))) if !hits.is_empty() => sections.push((name, hits)),
            Some((name, Ok(_))) => failures.push(format!("{name}: no results")),
            Some((name, Err(e))) => failures.push(format!("{name}: {e}")),
            None => failures.push("a source was too slow and was skipped".into()),
        }
    }
    if sections.is_empty() {
        let tried = failures.join("; ");
        // Tor is the one thing every source needs.
        if let Some(e) = failures.iter().find(|e| e.contains("Tor") || e.contains("turned off")) {
            return Err(e.clone());
        }
        return Ok(format!("No results for \"{q}\". Try different or fewer words. ({tried})"));
    }
    // Specialist sources first: they are why this focus was chosen.
    sections.sort_by_key(|(name, _)| name.starts_with("Web"));
    let mut out = format!("Search results for \"{q}\" (focus: {}, fetched privately):\n", focus.label());
    let mut i = 0;
    for (name, hits) in &sections {
        out.push_str(&format!("{name}:\n"));
        let take = if name.starts_with("Web") { limit } else { 4 };
        for h in hits.iter().take(take) {
            i += 1;
            out.push_str(&format!("{i}. {} - {}\n   {}\n", h.title, h.snippet, h.url));
        }
    }
    out.push_str("Use fetch_url on a link to read the full page.");
    Ok(out)
}

/// Wait this long for the first engine before asking the others as well.
const HEDGE_AFTER: std::time::Duration = std::time::Duration::from_secs(5);

/// The general web. The first engine is asked at once; if it hasn't answered after
/// `HEDGE_AFTER` (onion services are sometimes slow), the rest are asked too and the
/// first one with results wins. Then Wikipedia, which never blocks Tor.
fn general_hits(net: &Net, q: &str, focus: Focus, safe: Safe) -> (String, Result<Vec<Hit>, String>) {
    let mut queue = engines(net, q, focus, safe).into_iter();
    let total = queue.len();
    let (tx, rx) = std::sync::mpsc::channel();
    let launch = |e: (&'static str, String, Parser)| {
        let (tx, n) = (tx.clone(), net.clone());
        std::thread::spawn(move || {
            let (name, url, parse) = e;
            let r = n.fetch(&url, 3_000_000, "text/html").map(|f| parse(&String::from_utf8_lossy(&f.bytes)));
            let _ = tx.send((name, r));
        });
    };
    if let Some(e) = queue.next() {
        launch(e);
    }
    let start = std::time::Instant::now();
    let (mut launched, mut done) = (1.min(total), 0);
    let mut failures = Vec::new();
    while done < launched {
        let wait = if launched < total { HEDGE_AFTER.saturating_sub(start.elapsed()) } else { std::time::Duration::from_secs(60) };
        match rx.recv_timeout(wait) {
            Ok((name, Ok(hits))) if !hits.is_empty() => return (format!("Web ({name})"), Ok(hits)),
            Ok((name, r)) => {
                done += 1;
                let e = r.err().unwrap_or_else(|| "no results".into());
                if e.contains("Tor") || e.contains("turned off") {
                    return ("Web".into(), Err(e));
                }
                failures.push(format!("{name}: {e}"));
                // A failure needs no further waiting: bring in the rest now.
                for e in queue.by_ref() {
                    launch(e);
                    launched += 1;
                }
            }
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) if launched < total => {
                for e in queue.by_ref() {
                    launch(e);
                    launched += 1;
                }
            }
            Err(_) => break,
        }
    }
    match wikipedia_hits(net, q) {
        Ok(h) if !h.is_empty() => ("Web (Wikipedia)".into(), Ok(h)),
        Ok(_) => ("Web".into(), Err(failures.join("; "))),
        Err(e) => ("Web".into(), Err(format!("{}; Wikipedia: {e}", failures.join("; ")))),
    }
}

type Parser = fn(&str) -> Vec<Hit>;

/// Engines in the order they are tried. The onion service only exists inside Tor.
fn engines(net: &Net, q: &str, focus: Focus, safe: Safe) -> Vec<(&'static str, String, Parser)> {
    let news = focus == Focus::News;
    // Only parameters that change something: some engines mishandle empty ones.
    let ddg = |base: &str| {
        let mut p = vec![("q", q), ("kp", safe.ddg())];
        if news {
            p.push(("df", "w"));
        }
        api(base, &p)
    };
    let mut sp = vec![("query", q)];
    match safe {
        Safe::Off => sp.push(("qadf", "none")),
        Safe::Strict => sp.push(("qadf", "heavy")),
        Safe::Moderate => {}
    }
    if news {
        sp.push(("with_date", "w"));
    }
    let mut list: Vec<(&'static str, String, Parser)> = Vec::new();
    if net.mode.uses_tor() {
        list.push(("DuckDuckGo (onion)", ddg(&format!("https://{DDG_ONION}/html/")), parse_ddg));
    }
    list.push(("Startpage", api("https://www.startpage.com/sp/search", &sp), parse_startpage));
    list.push(("DuckDuckGo", ddg("https://html.duckduckgo.com/html/"), parse_ddg));
    list
}

/// The Stack Exchange science forum that fits the query, if any.
fn science_forum(q: &str) -> Option<&'static str> {
    const SITES: &[(&str, &[&str])] = &[
        ("physics", &["physics", "quantum", "particle", "relativity", "force", "energy", "gravity", "thermodynamics", "optics"]),
        ("chemistry", &["chemistry", "chemical", "molecule", "reaction", "compound", "acid", "enzyme", "catalyst"]),
        ("biology", &["biology", "gene", "genes", "dna", "protein", "cell", "cells", "species", "evolution", "virus"]),
        ("math", &["math", "theorem", "proof", "equation", "integral", "matrix", "probability", "algebra", "calculus"]),
        ("astronomy", &["astronomy", "star", "stars", "galaxy", "planet", "telescope", "nebula", "orbit"]),
        ("earthscience", &["climate", "earthquake", "volcano", "geology", "ocean", "atmosphere"]),
        ("medicalsciences", &["clinical", "disease", "drug", "vaccine", "cancer", "symptom", "medicine"]),
        ("stats", &["statistics", "regression", "variance", "distribution", "meta-analysis", "p-value"]),
    ];
    let words: Vec<String> = q.split_whitespace().map(|w| w.to_lowercase()).collect();
    SITES
        .iter()
        .map(|(site, keys)| (*site, words.iter().filter(|w| keys.contains(&w.as_str())).count()))
        .filter(|(_, n)| *n > 0)
        .max_by_key(|(_, n)| *n)
        .map(|(s, _)| s)
}

/// Research papers from OpenAlex, a free index of about 250 million scholarly works.
fn openalex_hits(net: &Net, q: &str) -> Result<Vec<Hit>, String> {
    let v = net.get_json(&api(
        "https://api.openalex.org/works",
        &[("search", q), ("per_page", "5"), ("select", "id,title,doi,publication_year,cited_by_count,primary_location,open_access,abstract_inverted_index")],
    ))?;
    Ok(v["results"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|w| {
            let title = one_line(w["title"].as_str()?, 160);
            let url = w["open_access"]["oa_url"].as_str().or(w["doi"].as_str()).or(w["id"].as_str())?.to_string();
            let venue = w["primary_location"]["source"]["display_name"].as_str().unwrap_or("");
            let year = w["publication_year"].as_i64().map(|y| y.to_string()).unwrap_or_default();
            let cites = w["cited_by_count"].as_i64().unwrap_or(0);
            let meta = [year, venue.to_string(), format!("{cites} citations")].into_iter().filter(|s| !s.is_empty()).collect::<Vec<_>>().join(", ");
            let abstract_text = rebuild_abstract(&w["abstract_inverted_index"]);
            Some(Hit { title, url, snippet: one_line(&format!("({meta}) {abstract_text}"), 300) })
        })
        .collect())
}

/// OpenAlex stores abstracts as word -> positions; put the words back in order.
fn rebuild_abstract(index: &Value) -> String {
    let Some(map) = index.as_object() else { return String::new() };
    let mut words: Vec<(u64, &str)> = map
        .iter()
        .flat_map(|(w, pos)| pos.as_array().into_iter().flatten().filter_map(move |p| p.as_u64().map(|p| (p, w.as_str()))))
        .collect();
    words.sort_by_key(|(p, _)| *p);
    words.into_iter().take(60).map(|(_, w)| w).collect::<Vec<_>>().join(" ")
}

/// Questions (with their scores and whether they were answered) from a Stack Exchange site.
fn stackexchange_hits(net: &Net, q: &str, site: &str) -> Result<Vec<Hit>, String> {
    let v = net.get_json(&api(
        "https://api.stackexchange.com/2.3/search/advanced",
        &[("q", q), ("site", site), ("order", "desc"), ("sort", "relevance"), ("pagesize", "5"), ("filter", "withbody")],
    ))?;
    if let Some(e) = v["error_message"].as_str() {
        return Err(e.to_string());
    }
    Ok(v["items"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|it| {
            let title = one_line(&html_to_text(it["title"].as_str()?), 160);
            let url = it["link"].as_str()?.to_string();
            let state = if it["accepted_answer_id"].is_number() { "accepted answer" } else if it["is_answered"].as_bool() == Some(true) { "answered" } else { "unanswered" };
            let score = it["score"].as_i64().unwrap_or(0);
            let body = html_to_text(it["body"].as_str().unwrap_or(""));
            Some(Hit { title, url, snippet: one_line(&format!("(score {score}, {state}) {body}"), 300) })
        })
        .collect())
}

/// Repositories from GitHub's public search (limited to a few searches a minute without an account).
fn github_hits(net: &Net, q: &str) -> Result<Vec<Hit>, String> {
    let v = net.get_json(&api("https://api.github.com/search/repositories", &[("q", q), ("per_page", "4")]))?;
    Ok(v["items"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|r| {
            let stars = r["stargazers_count"].as_i64().unwrap_or(0);
            let lang = r["language"].as_str().unwrap_or("");
            Some(Hit {
                title: r["full_name"].as_str()?.to_string(),
                url: r["html_url"].as_str()?.to_string(),
                snippet: one_line(&format!("({stars} stars{}) {}", if lang.is_empty() { String::new() } else { format!(", {lang}") }, r["description"].as_str().unwrap_or("")), 240),
            })
        })
        .collect())
}

/// Text from just after `start` (and the end of the tag it is in) up to `end`.
fn tag_text<'a>(chunk: &'a str, start: &str, end: &str) -> Option<&'a str> {
    let from = chunk.find(start)? + start.len();
    let from = from + chunk[from..].find('>')? + 1;
    let to = chunk[from..].find(end)?;
    Some(&chunk[from..from + to])
}

fn attr_value<'a>(chunk: &'a str, name: &str) -> Option<&'a str> {
    let pat = format!("{name}=\"");
    let from = chunk.find(&pat)? + pat.len();
    Some(&chunk[from..from + chunk[from..].find('"')?])
}

fn clean(html: &str, max: usize) -> String {
    one_line(&html_to_text(html), max)
}

/// Only public web pages, never the engine's own links or ads.
fn usable_link(link: &str) -> Option<String> {
    let u = Url::parse(link).ok()?;
    let host = u.host_str()?.to_ascii_lowercase();
    if !matches!(u.scheme(), "https" | "http") || host.contains("duckduckgo") || host.contains("startpage.com") {
        return None;
    }
    let mut u = u;
    crate::net::strip_tracking(&mut u);
    Some(u.to_string())
}

fn parse_ddg(html: &str) -> Vec<Hit> {
    let mut hits = Vec::new();
    for chunk in html.split("class=\"result__a\"").skip(1) {
        let Some(href) = attr_value(chunk, "href") else { continue };
        let href = href.replace("&amp;", "&");
        // Result links go through /l/?uddg=<real address>; read it straight out.
        let real = Url::parse("https://duckduckgo.com")
            .ok()
            .and_then(|b| b.join(&href).ok())
            .and_then(|u| u.query_pairs().find(|(k, _)| k == "uddg").map(|(_, v)| v.into_owned()))
            .unwrap_or(href);
        let Some(url) = usable_link(&real) else { continue };
        let title = clean(tag_text(chunk, "", "</a>").unwrap_or(""), 140);
        let snippet = clean(tag_text(chunk, "class=\"result__snippet\"", "</a>").unwrap_or(""), 260);
        if !title.is_empty() && !hits.iter().any(|h: &Hit| h.url == url) {
            hits.push(Hit { title, url, snippet });
        }
    }
    hits
}

fn parse_startpage(html: &str) -> Vec<Hit> {
    let mut hits = Vec::new();
    for chunk in html.split("class=\"result-title result-link").skip(1) {
        let Some(url) = attr_value(chunk, "href").and_then(|h| usable_link(&h.replace("&amp;", "&"))) else { continue };
        let title = clean(tag_text(chunk, "<h2", "</h2>").unwrap_or(""), 140);
        let snippet = clean(tag_text(chunk, "class=\"description", "</p>").unwrap_or(""), 260);
        if !title.is_empty() && !hits.iter().any(|h: &Hit| h.url == url) {
            hits.push(Hit { title, url, snippet });
        }
    }
    hits
}

fn wikipedia_hits(net: &Net, q: &str) -> Result<Vec<Hit>, String> {
    let v = net.get_json(&api(
        "https://en.wikipedia.org/w/api.php",
        &[("action", "query"), ("list", "search"), ("srsearch", q), ("srlimit", "8"), ("srprop", "snippet"), ("format", "json")],
    ))?;
    Ok(v["query"]["search"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|h| {
            let title = h["title"].as_str()?;
            Some(Hit {
                title: title.to_string(),
                url: format!("https://en.wikipedia.org/wiki/{}", title.replace(' ', "_")),
                snippet: one_line(&html_to_text(h["snippet"].as_str().unwrap_or("")), 220),
            })
        })
        .collect())
}

// ---------------------------------------------------------------- images

/// Decodes untrusted image bytes with strict limits and re-encodes them, which
/// drops metadata and anything that isn't pixels. Returns (mime, w, h, bytes).
pub fn process_image(bytes: &[u8]) -> Result<(String, u32, u32, Vec<u8>), String> {
    let decoded = std::panic::catch_unwind(|| -> Result<DynamicImage, String> {
        let mut r = ImageReader::new(Cursor::new(bytes))
            .with_guessed_format()
            .map_err(|e| e.to_string())?;
        match r.format() {
            Some(ImageFormat::Jpeg | ImageFormat::Png | ImageFormat::Gif | ImageFormat::WebP | ImageFormat::Bmp) => {}
            _ => return Err("Not a supported image (JPEG, PNG, GIF, WebP or BMP).".into()),
        }
        let mut limits = Limits::default();
        limits.max_image_width = Some(12_000);
        limits.max_image_height = Some(12_000);
        limits.max_alloc = Some(160 * 1_048_576);
        r.limits(limits);
        r.decode().map_err(|e| format!("Could not decode the image: {e}"))
    })
    .map_err(|_| "The image is malformed.".to_string())??;

    let img = if decoded.width().max(decoded.height()) > STORE_MAX_SIDE {
        decoded.resize(STORE_MAX_SIDE, STORE_MAX_SIDE, image::imageops::FilterType::Triangle)
    } else {
        decoded
    };
    let (w, h) = (img.width(), img.height());
    let mut out = Vec::new();
    if img.color().has_alpha() {
        img.write_to(&mut Cursor::new(&mut out), ImageFormat::Png).map_err(|e| e.to_string())?;
        Ok(("image/png".into(), w, h, out))
    } else {
        img.to_rgb8()
            .write_with_encoder(image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, 85))
            .map_err(|e| e.to_string())?;
        Ok(("image/jpeg".into(), w, h, out))
    }
}

struct Candidate {
    title: String,
    description: String,
    credit: String,
    page_url: String,
    image_url: String,
}

fn commons_candidates(net: &Net, query: &str, want: usize) -> Result<Vec<Candidate>, String> {
    let search = format!("{query} filetype:bitmap");
    let limit = (want * 3).clamp(10, 36).to_string();
    let v = net.get_json(&api(
        "https://commons.wikimedia.org/w/api.php",
        &[
            ("action", "query"),
            ("generator", "search"),
            ("gsrsearch", &search),
            ("gsrnamespace", "6"),
            ("gsrlimit", &limit),
            ("prop", "imageinfo"),
            ("iiprop", "url|mime|size|extmetadata"),
            ("iiurlwidth", "1024"),
            ("iiextmetadatafilter", "ImageDescription|Artist|LicenseShortName|ObjectName"),
            ("format", "json"),
        ],
    ))?;
    let mut pages: Vec<&Value> = v["query"]["pages"].as_object().map(|o| o.values().collect()).unwrap_or_default();
    pages.sort_by_key(|p| p["index"].as_i64().unwrap_or(i64::MAX));
    Ok(pages
        .into_iter()
        .filter_map(|p| {
            let info = p["imageinfo"].get(0)?;
            let mime = info["mime"].as_str().unwrap_or("");
            if !["image/jpeg", "image/png", "image/gif", "image/webp"].contains(&mime) {
                return None;
            }
            let meta = &info["extmetadata"];
            let field = |k: &str| html_to_text(meta[k]["value"].as_str().unwrap_or(""));
            let file = p["title"].as_str().unwrap_or("").trim_start_matches("File:");
            let name = file.rsplit_once('.').map(|(n, _)| n).unwrap_or(file).replace('_', " ");
            let object = field("ObjectName");
            let artist = one_line(&field("Artist"), 60);
            let license = field("LicenseShortName");
            let credit = match (artist.is_empty(), license.is_empty()) {
                (false, false) => format!("{artist}, {license}"),
                (false, true) => artist,
                (true, false) => license,
                _ => String::new(),
            };
            Some(Candidate {
                title: one_line(if object.is_empty() { &name } else { &object }, 90),
                description: one_line(&field("ImageDescription"), 200),
                credit,
                page_url: info["descriptionurl"].as_str().unwrap_or("").to_string(),
                image_url: info["thumburl"].as_str().or(info["url"].as_str())?.to_string(),
            })
        })
        .collect())
}

/// Words that say what kind of result is wanted rather than what it shows.
const FILLER: &[&str] = &[
    "image", "images", "picture", "pictures", "pic", "pics", "photo", "photos", "photograph", "photographs",
    "video", "videos", "clip", "clips", "footage", "film", "watch", "show", "me", "find", "pull", "up",
    "some", "of", "a", "an", "the", "please", "reference", "references", "preferably", "vibes", "vibe",
];

/// The query without filler, and the words results are scored on.
fn keywords(query: &str) -> (String, Vec<String>) {
    let words: Vec<&str> = query
        .split(|c: char| c.is_whitespace() || c == ',')
        .filter(|w| !w.is_empty() && !FILLER.contains(&w.to_lowercase().as_str()))
        .collect();
    let cleaned = if words.is_empty() { query.trim().to_string() } else { words.join(" ") };
    let mut keys: Vec<String> = Vec::new();
    for w in &words {
        let w = w.to_lowercase().trim_matches(|c: char| !c.is_alphanumeric()).to_string();
        let w = if w.len() > 4 { w.trim_end_matches('s').to_string() } else { w };
        if w.len() > 2 && !keys.contains(&w) {
            keys.push(w);
        }
    }
    (cleaned, keys)
}

/// Best matches first. Each keyword counts double in the title, and counts more the
/// fewer results contain it (inverse document frequency, as search engines do), so
/// "guitar" outweighs "lesson" in "guitar lesson beginner". Results scoring under half
/// the best are dropped, so one shared word ("slow HTTP server" for "slow mellow
/// music") doesn't count as a match; so are repeats of a title already kept.
/// Returns true when the best result still matches no keyword.
fn rank<T>(items: &mut Vec<T>, keys: &[String], text: impl Fn(&T) -> (&str, &str)) -> bool {
    let docs: Vec<(String, String)> = items.iter().map(|i| {
        let (t, d) = text(i);
        (t.to_lowercase(), d.to_lowercase())
    }).collect();
    let n = docs.len().max(1) as f32;
    let weight: Vec<f32> = keys
        .iter()
        .map(|k| {
            let df = docs.iter().filter(|(t, d)| t.contains(k.as_str()) || d.contains(k.as_str())).count() as f32;
            (1.0 + n / (1.0 + df)).ln()
        })
        .collect();
    let mut scored: Vec<(f32, String, T)> = items
        .drain(..)
        .zip(docs)
        .map(|(i, (t, d))| {
            let s = keys
                .iter()
                .zip(&weight)
                .map(|(k, w)| if t.contains(k.as_str()) { 2.0 * w } else if d.contains(k.as_str()) { *w } else { 0.0 })
                .sum();
            (s, t, i)
        })
        .collect();
    scored.sort_by(|a, b| b.0.total_cmp(&a.0));
    let top = scored.first().map(|s| s.0).unwrap_or(0.0);
    let mut titles = std::collections::HashSet::new();
    items.extend(
        scored
            .into_iter()
            .filter(|(s, t, _)| *s >= top / 2.0 && titles.insert(t.chars().filter(|c| c.is_alphanumeric()).take(40).collect::<String>()))
            .map(|(_, _, i)| i),
    );
    top <= 0.0 && !keys.is_empty()
}

/// Shorter versions of a long query to try when the full one finds too little:
/// the last words (usually the subject: "fairytale anime") and the first ones.
fn narrower(q: &str) -> Vec<String> {
    let w: Vec<&str> = q.split_whitespace().collect();
    if w.len() <= 2 {
        return Vec::new();
    }
    let mut out = vec![w[w.len() - 2..].join(" "), w[..2].join(" ")];
    if w.len() > 3 {
        out.insert(1, w[w.len() - 3..].join(" "));
    }
    out
}

type Job<T> = Box<dyn FnOnce() -> T + Send>;

/// Sources that haven't answered by now are skipped…
const SEARCH_DEADLINE: std::time::Duration = std::time::Duration::from_secs(20);
/// …unless none has, then the first answer within this is used.
const SEARCH_PATIENCE: std::time::Duration = std::time::Duration::from_secs(60);

/// Runs jobs in parallel and returns their results in order, or None for a job
/// that missed the deadline. A slow site therefore can't hold up the answer;
/// if nothing at all has arrived by then, waits up to `patience` for the first.
fn gather<T: Send + 'static>(jobs: Vec<Job<T>>, deadline: std::time::Duration, patience: std::time::Duration) -> Vec<Option<T>> {
    let start = std::time::Instant::now();
    let (tx, rx) = std::sync::mpsc::channel();
    let n = jobs.len();
    for (i, job) in jobs.into_iter().enumerate() {
        let tx = tx.clone();
        std::thread::spawn(move || {
            let _ = tx.send((i, job()));
        });
    }
    drop(tx);
    let mut out: Vec<Option<T>> = (0..n).map(|_| None).collect();
    let mut got = 0;
    while got < n {
        let limit = if got == 0 { patience } else { deadline };
        let Some(left) = limit.checked_sub(start.elapsed()) else { break };
        match rx.recv_timeout(left) {
            Ok((i, r)) => {
                out[i] = Some(r);
                got += 1;
            }
            Err(_) => break,
        }
    }
    out
}

/// DuckDuckGo's web image search (through its onion service in the Tor modes). Pictures
/// are taken from the search engine's own thumbnail cache, so the sites that host the
/// originals are never contacted.
fn web_image_candidates(net: &Net, query: &str, safe: Safe) -> Result<Vec<Candidate>, String> {
    let host = if net.mode.uses_tor() { format!("https://{DDG_ONION}") } else { "https://duckduckgo.com".to_string() };
    let page = net.fetch(&api(&format!("{host}/"), &[("q", query), ("iax", "images"), ("ia", "images"), ("kp", safe.ddg())]), 2_000_000, "text/html")?;
    let html = String::from_utf8_lossy(&page.bytes);
    // The search page carries a token the image endpoint needs.
    let vqd: String = html
        .split("vqd=")
        .nth(1)
        .map(|s| s.trim_start_matches(['"', '\'']).chars().take_while(|c| c.is_ascii_digit() || *c == '-').collect())
        .unwrap_or_default();
    if vqd.is_empty() {
        return Err("The image search did not answer as expected.".into());
    }
    // "p" is the image search's safe-search level.
    let v = net.get_json(&api(&format!("{host}/i.js"), &[("l", "us-en"), ("o", "json"), ("q", query), ("vqd", &vqd), ("f", ",,,,,"), ("p", safe.ddg())]))?;
    Ok(v["results"]
        .as_array()
        .into_iter()
        .flatten()
        .take(30)
        .filter_map(|r| {
            let page = r["url"].as_str().unwrap_or("");
            let site = Url::parse(page).ok().and_then(|u| u.host_str().map(|h| h.trim_start_matches("www.").to_string())).unwrap_or_default();
            // Stock sites prefix titles ("Premium Photo | …"), which hides repeats of one picture.
            let raw = r["title"].as_str()?;
            let title = match raw.split_once(" | ") {
                Some((head, rest)) if head.len() < 24 && head.to_lowercase().starts_with("premium") => rest,
                _ => raw,
            };
            Some(Candidate {
                title: one_line(title, 90),
                description: String::new(),
                credit: site,
                page_url: page.to_string(),
                image_url: r["thumbnail"].as_str().filter(|t| t.starts_with("https://"))?.to_string(),
            })
        })
        .collect())
}

/// NASA's image library: space, Earth science and aeronautics, public domain.
fn nasa_candidates(net: &Net, query: &str) -> Result<Vec<Candidate>, String> {
    let v = net.get_json(&api("https://images-api.nasa.gov/search", &[("q", query), ("media_type", "image"), ("page_size", "20")]))?;
    Ok(v["collection"]["items"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|it| {
            let d = it["data"].get(0)?;
            let id = d["nasa_id"].as_str()?;
            Some(Candidate {
                title: one_line(d["title"].as_str()?, 90),
                description: one_line(&html_to_text(d["description"].as_str().unwrap_or("")), 200),
                credit: one_line(d["center"].as_str().map(|c| format!("NASA {c}")).as_deref().unwrap_or("NASA"), 40),
                page_url: format!("https://images.nasa.gov/details/{id}"),
                image_url: it["links"].get(0)?["href"].as_str().filter(|h| h.starts_with("https://"))?.to_string(),
            })
        })
        .collect())
}

pub fn image_search(net: &Net, query: &str, count: usize, focus: Focus, safe: Safe, blocked: &[String]) -> Result<ToolOutput, String> {
    let (q, keys) = keywords(query);
    if q.is_empty() {
        return Err("Empty search query.".into());
    }
    safe.check(query)?;
    check_blocked(blocked, query)?;
    let q = q.as_str();
    let want = count.clamp(1, 12);
    // The web image search covers everything; Commons adds openly licensed,
    // well-described photos (it matches every word, so shorter queries run alongside);
    // NASA adds space and Earth science. On equal relevance, earlier sources win.
    let mut jobs: Vec<Job<Result<Vec<Candidate>, String>>> = Vec::new();
    if focus == Focus::Science {
        let (n, v) = (net.clone(), q.to_string());
        jobs.push(Box::new(move || nasa_candidates(&n, &v)));
    }
    let (n, v) = (net.clone(), q.to_string());
    jobs.push(Box::new(move || web_image_candidates(&n, &v, safe)));
    for variant in std::iter::once(q.to_string()).chain(narrower(q)) {
        let n = net.clone();
        jobs.push(Box::new(move || commons_candidates(&n, &variant, want)));
    }
    let results = gather(jobs, SEARCH_DEADLINE, SEARCH_PATIENCE);
    let errors: Vec<String> = results.iter().filter_map(|r| r.as_ref().and_then(|r| r.as_ref().err().cloned())).collect();
    let mut candidates: Vec<Candidate> = results.into_iter().flatten().flatten().flatten().collect();
    if candidates.is_empty() && !errors.is_empty() {
        return Err(format!("Image search failed ({}). Try again.", errors.join("; ")));
    }
    let mut seen = std::collections::HashSet::new();
    candidates.retain(|c| {
        seen.insert(c.image_url.clone())
            && blocked_term(blocked, &format!("{} {} {} {}", c.title, c.description, c.credit, c.page_url)).is_none()
    });
    let weak = rank(&mut candidates, &keys, |c| (c.title.as_str(), c.description.as_str()));
    // Variety: at most two pictures per site (or artist) first, the rest after.
    let mut per_site: std::collections::HashMap<String, usize> = std::collections::HashMap::new();
    let (first, rest): (Vec<Candidate>, Vec<Candidate>) = candidates.into_iter().partition(|c| {
        let who = c.credit.split(" on ").next().unwrap_or(&c.credit).to_lowercase();
        let n = per_site.entry(if c.title.contains(" by ") { c.title.rsplit(" by ").next().unwrap_or("").to_lowercase() } else { who }).or_default();
        *n += 1;
        *n <= 2
    });
    let mut candidates = first;
    candidates.extend(rest);
    if candidates.is_empty() {
        return Ok(ToolOutput::text(format!("No images found for \"{q}\". Try a simpler or more general query.")));
    }
    // Download a few at a time over the same circuit; keep search-result order.
    let mut media: Vec<NewMedia> = Vec::new();
    let mut failed = 0;
    for chunk in candidates.chunks(4) {
        if media.len() >= want {
            break;
        }
        let results: Vec<Result<NewMedia, String>> = std::thread::scope(|s| {
            let handles: Vec<_> = chunk
                .iter()
                .map(|c| {
                    s.spawn(move || {
                        let f = net.fetch(&c.image_url, MAX_IMAGE_BYTES, "image/avif,image/webp,image/png,image/jpeg,*/*;q=0.5")?;
                        let (mime, width, height, bytes) = process_image(&f.bytes)?;
                        Ok(NewMedia {
                            mime,
                            title: c.title.clone(),
                            description: c.description.clone(),
                            credit: c.credit.clone(),
                            page_url: c.page_url.clone(),
                            source_url: f.url.to_string(),
                            width,
                            height,
                            bytes,
                        })
                    })
                })
                .collect();
            handles.into_iter().map(|h| h.join().unwrap_or_else(|_| Err("download crashed".into()))).collect()
        });
        for r in results {
            match r {
                Ok(m) if media.len() < want => media.push(m),
                Ok(_) => {}
                Err(_) => failed += 1,
            }
        }
    }
    if media.is_empty() {
        return Err(format!("Found images for \"{q}\" but none could be downloaded ({failed} failed). Try again."));
    }
    let mut text = format!(
        "{} images for \"{q}\" were downloaded privately and are now shown to the user. \
         Do not repeat links or write image markdown; describe or compare them briefly if useful.\n",
        media.len()
    );
    if weak {
        text.push_str("None of these clearly match the request. Tell the user, and offer to search again with different keywords.\n");
    }
    for (i, m) in media.iter().enumerate() {
        text.push_str(&format!("{}. {}", i + 1, m.title));
        if !m.credit.is_empty() {
            text.push_str(&format!(" ({})", m.credit));
        }
        if !m.description.is_empty() {
            text.push_str(&format!(" - {}", one_line(&m.description, 140)));
        }
        text.push('\n');
    }
    Ok(ToolOutput { ok: true, text, media })
}

// ---------------------------------------------------------------- video search

/// A video Lantern can play: an MP4-family file of at most `video::MAX_BYTES`.
struct VideoHit {
    title: String,
    description: String,
    credit: String,
    page_url: String,
    video_url: String,
    poster_url: String,
}

/// Wikimedia Commons converts every video to a 360p MP4-family file, which Windows plays.
fn commons_videos(net: &Net, query: &str) -> Result<Vec<VideoHit>, String> {
    let search = format!("{query} filetype:video");
    let v = net.get_json(&api(
        "https://commons.wikimedia.org/w/api.php",
        &[
            ("action", "query"),
            ("generator", "search"),
            ("gsrsearch", &search),
            ("gsrnamespace", "6"),
            ("gsrlimit", "10"),
            ("prop", "videoinfo"),
            ("viprop", "url|mime|size|derivatives|extmetadata"),
            ("viurlwidth", "640"),
            ("viextmetadatafilter", "ImageDescription|Artist|LicenseShortName|ObjectName"),
            ("format", "json"),
        ],
    ))?;
    let mut pages: Vec<&Value> = v["query"]["pages"].as_object().map(|o| o.values().collect()).unwrap_or_default();
    pages.sort_by_key(|p| p["index"].as_i64().unwrap_or(i64::MAX));
    Ok(pages
        .into_iter()
        .filter_map(|p| {
            let info = p["videoinfo"].get(0)?;
            let derived = info["derivatives"].as_array().and_then(|d| {
                d.iter()
                    .find(|x| x["transcodekey"].as_str() == Some("360p.mpeg4.mov"))
                    .and_then(|x| x["src"].as_str())
            });
            let original_mp4 = (info["mime"].as_str() == Some("video/mp4")
                && info["size"].as_u64().unwrap_or(u64::MAX) <= crate::video::MAX_BYTES)
                .then(|| info["url"].as_str())
                .flatten();
            let video_url = derived.or(original_mp4)?.to_string();
            let meta = &info["extmetadata"];
            let field = |k: &str| html_to_text(meta[k]["value"].as_str().unwrap_or(""));
            let file = p["title"].as_str().unwrap_or("").trim_start_matches("File:");
            let name = file.rsplit_once('.').map(|(n, _)| n).unwrap_or(file).replace('_', " ");
            let object = field("ObjectName");
            let artist = one_line(&field("Artist"), 60);
            let license = field("LicenseShortName");
            Some(VideoHit {
                title: one_line(if object.is_empty() { &name } else { &object }, 90),
                description: one_line(&field("ImageDescription"), 200),
                credit: [artist, license].into_iter().filter(|s| !s.is_empty()).collect::<Vec<_>>().join(", "),
                page_url: info["descriptionurl"].as_str().unwrap_or("").to_string(),
                video_url,
                poster_url: info["thumburl"].as_str().unwrap_or("").to_string(),
            })
        })
        .collect())
}

/// Internet Archive items with an H.264 MP4 small enough to play.
fn archive_videos(net: &Net, query: &str, want: usize) -> Result<Vec<VideoHit>, String> {
    let search = |q: &str| -> Vec<Value> {
        let q = format!("({q}) AND mediatype:movies AND format:\"h.264\"");
        net.get_json(&api(
            "https://archive.org/advancedsearch.php",
            &[("q", &q), ("fl[]", "identifier"), ("fl[]", "title"), ("fl[]", "creator"), ("rows", "8"), ("output", "json")],
        ))
        .ok()
        .and_then(|v| v["response"]["docs"].as_array().cloned())
        .unwrap_or_default()
    };
    // Every word must match, so long queries often find nothing: retry with shorter ones.
    let mut docs = search(query);
    for variant in narrower(query) {
        if docs.len() >= want {
            break;
        }
        for d in search(&variant) {
            if !docs.iter().any(|x| x["identifier"] == d["identifier"]) {
                docs.push(d);
            }
        }
    }
    let ids: Vec<(String, Value)> = docs
        .into_iter()
        .filter_map(|d| {
            let id = d["identifier"].as_str()?.to_string();
            // Mirrors of other sites' uploads are usually not the uploader's to share.
            let ok = id.chars().all(|c| c.is_ascii_alphanumeric() || "-_.".contains(c)) && !id.starts_with("youtube-");
            ok.then_some((id, d))
        })
        .take(want * 2)
        .collect();
    // Item details in parallel: one at a time over Tor took tens of seconds.
    let metas: Vec<Option<Value>> = std::thread::scope(|s| {
        let hs: Vec<_> = ids.iter().map(|(id, _)| s.spawn(move || net.get_json(&format!("https://archive.org/metadata/{id}")).ok())).collect();
        hs.into_iter().map(|h| h.join().ok().flatten()).collect()
    });
    let mut out = Vec::new();
    for ((id, doc), meta) in ids.iter().zip(metas) {
        if out.len() >= want {
            break;
        }
        let Some(meta) = meta else { continue };
        // The smallest MP4 that still fits: these are usually the web-quality copies.
        let file = meta["files"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|f| f["name"].as_str().map(|n| n.to_lowercase().ends_with(".mp4")).unwrap_or(false))
            .filter_map(|f| {
                let size = f["size"].as_str().and_then(|s| s.parse::<u64>().ok())?;
                (size > 0 && size <= crate::video::MAX_BYTES).then(|| (size, f["name"].as_str().unwrap_or("").to_string()))
            })
            .min_by_key(|(size, _)| *size);
        let Some((_, name)) = file else { continue };
        let mut url = Url::parse("https://archive.org/download/").expect("static url");
        url.path_segments_mut().expect("base").pop_if_empty().push(id).push(&name);
        let text = |v: &Value| match v {
            Value::Array(a) => a.first().and_then(|x| x.as_str()).unwrap_or("").to_string(),
            v => v.as_str().unwrap_or("").to_string(),
        };
        out.push(VideoHit {
            title: one_line(&text(&doc["title"]), 90),
            description: one_line(&html_to_text(&text(&meta["metadata"]["description"])), 200),
            credit: one_line(&text(&doc["creator"]), 60),
            page_url: format!("https://archive.org/details/{id}"),
            video_url: url.to_string(),
            poster_url: format!("https://archive.org/services/img/{id}"),
        });
    }
    Ok(out)
}

/// Finds playable videos and shows them in the chat with a poster picture.
/// Only the posters are downloaded now; a video is fetched when the user plays it.
pub fn video_search(net: &Net, query: &str, want: usize, blocked: &[String]) -> Result<ToolOutput, String> {
    let (q, keys) = keywords(query);
    if q.is_empty() {
        return Err("Empty search query.".into());
    }
    check_blocked(blocked, query)?;
    let q = q.as_str();
    // Commons is strong on nature, science and history; the Internet Archive on older
    // films, recordings and talks. Ask both at once and keep whichever match best.
    let mut jobs: Vec<Job<Result<Vec<VideoHit>, String>>> = Vec::new();
    {
        let (n, v) = (net.clone(), q.to_string());
        jobs.push(Box::new(move || commons_videos(&n, &v)));
        let (n, v) = (net.clone(), q.to_string());
        jobs.push(Box::new(move || archive_videos(&n, &v, want)));
        for variant in narrower(q) {
            let n = net.clone();
            jobs.push(Box::new(move || commons_videos(&n, &variant)));
        }
    }
    let results = gather(jobs, SEARCH_DEADLINE, SEARCH_PATIENCE);
    let errors: Vec<String> = results.iter().filter_map(|r| r.as_ref().and_then(|r| r.as_ref().err().cloned())).collect();
    let mut hits: Vec<VideoHit> = results.into_iter().flatten().flatten().flatten().collect();
    if hits.is_empty() && !errors.is_empty() {
        return Err(format!("Video search failed ({}). Try again.", errors.join("; ")));
    }
    let mut seen = std::collections::HashSet::new();
    hits.retain(|h| {
        seen.insert(h.video_url.clone())
            && seen.insert(h.title.to_lowercase())
            && blocked_term(blocked, &format!("{} {} {} {}", h.title, h.description, h.credit, h.page_url)).is_none()
    });
    let weak = rank(&mut hits, &keys, |h| (h.title.as_str(), h.description.as_str()));
    hits.truncate(want);
    if hits.is_empty() {
        return Ok(ToolOutput::text(format!("No playable videos found for \"{q}\". Try a simpler or more general query.")));
    }
    // Posters load in parallel; one that is slow or fails is simply left out, since the
    // video still plays without it.
    let jobs: Vec<Job<Option<(u32, u32, Vec<u8>)>>> = hits
        .iter()
        .map(|h| {
            let (n, url) = (net.clone(), h.poster_url.clone());
            Box::new(move || {
                if url.is_empty() {
                    return None;
                }
                let f = n.fetch(&url, MAX_IMAGE_BYTES, "image/png,image/jpeg,*/*;q=0.5").ok()?;
                process_image(&f.bytes).ok().map(|(_, w, h, b)| (w, h, b))
            }) as Job<_>
        })
        .collect();
    let posters = gather(jobs, std::time::Duration::from_secs(15), std::time::Duration::from_secs(15));
    let media: Vec<NewMedia> = hits
        .iter()
        .zip(posters)
        .map(|(h, p)| {
            let (width, height, bytes) = p.flatten().unwrap_or((0, 0, Vec::new()));
            NewMedia {
                mime: "video/mp4".into(),
                title: h.title.clone(),
                description: h.description.clone(),
                credit: h.credit.clone(),
                page_url: h.page_url.clone(),
                source_url: h.video_url.clone(),
                width,
                height,
                bytes,
            }
        })
        .collect();
    let mut text = format!(
        "{} videos for \"{q}\" are now shown to the user, who can play them in the chat. \
         Do not repeat links; say briefly what each one shows if useful.\n",
        media.len()
    );
    if weak {
        text.push_str("None of these clearly match the request. Tell the user, and offer to search again with different keywords.\n");
    }
    for (i, m) in media.iter().enumerate() {
        text.push_str(&format!("{}. {}", i + 1, m.title));
        if !m.description.is_empty() {
            text.push_str(&format!(" - {}", one_line(&m.description, 140)));
        }
        text.push('\n');
    }
    Ok(ToolOutput { ok: true, text, media })
}

// ---------------------------------------------------------------- fetch

fn wikipedia_article(net: &Net, url: &Url) -> Option<Result<String, String>> {
    let host = url.host_str()?;
    if !host.ends_with(".wikipedia.org") {
        return None;
    }
    let title = url.path().strip_prefix("/wiki/")?;
    let title = percent_decode(title).replace('_', " ");
    let base = format!("https://{host}/w/api.php");
    Some(net.get_json(&api(
        &base,
        &[
            ("action", "query"),
            ("prop", "extracts"),
            ("explaintext", "1"),
            ("redirects", "1"),
            ("titles", &title),
            ("format", "json"),
        ],
    ))
    .map(|v| {
        let page = v["query"]["pages"].as_object().and_then(|o| o.values().next().cloned()).unwrap_or_default();
        let text = page["extract"].as_str().unwrap_or("");
        if text.is_empty() {
            format!("No article named \"{title}\" was found.")
        } else {
            format!("{}\n\n{}", page["title"].as_str().unwrap_or(&title), text)
        }
    }))
}

fn percent_decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' && i + 2 < b.len() {
            if let Ok(v) = u8::from_str_radix(&s[i + 1..i + 3], 16) {
                out.push(v);
                i += 3;
                continue;
            }
        }
        out.push(b[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// Challenge pages (Cloudflare and similar) that stand in for the real page.
fn is_bot_check(text: &str) -> bool {
    let t = text.to_lowercase();
    t.len() < 3000
        && [
            "request is being verified",
            "verify you are human",
            "verifying you are human",
            "checking your browser",
            "enable javascript and cookies to continue",
            "attention required! | cloudflare",
            "are you a robot",
            "unusual traffic from your computer",
        ]
        .iter()
        .any(|m| t.contains(m))
}

pub fn fetch_url(net: &Net, raw: &str) -> Result<ToolOutput, String> {
    let url = Url::parse(raw.trim()).map_err(|e| format!("Bad address: {e}"))?;
    if let Some(r) = wikipedia_article(net, &url) {
        return r.map(ToolOutput::text);
    }
    let f = net.fetch(
        url.as_str(),
        MAX_DOC_BYTES,
        "text/html,application/xhtml+xml,application/pdf,image/*,text/plain;q=0.9,*/*;q=0.5",
    )?;
    let host = f.url.host_str().unwrap_or("").to_string();

    if f.bytes.starts_with(b"%PDF") {
        let text = std::panic::catch_unwind(|| pdf_extract::extract_text_from_mem(&f.bytes))
            .map_err(|_| "The PDF is malformed.".to_string())?
            .map_err(|e| format!("Could not read the PDF: {e}"))?;
        if text.trim().is_empty() {
            return Ok(ToolOutput::text("The PDF has no extractable text (it may be scanned images).".into()));
        }
        return Ok(ToolOutput::text(format!("PDF from {host}:\n\n{}", text.trim())));
    }
    if image::guess_format(&f.bytes).is_ok() || f.content_type.starts_with("image/") {
        let (mime, width, height, bytes) = process_image(&f.bytes)?;
        let title = f
            .url
            .path_segments()
            .and_then(|s| s.last().map(|n| percent_decode(n)))
            .filter(|n| !n.is_empty())
            .unwrap_or_else(|| host.clone());
        let text = format!("The image ({width}x{height}) from {host} is now shown to the user.");
        return Ok(ToolOutput {
            ok: true,
            text,
            media: vec![NewMedia {
                mime,
                title,
                description: String::new(),
                credit: host,
                page_url: String::new(),
                source_url: f.url.to_string(),
                width,
                height,
                bytes,
            }],
        });
    }
    let body = String::from_utf8_lossy(&f.bytes);
    let ct = f.content_type.as_str();
    if ct.contains("html") || body.trim_start().starts_with('<') {
        let text = html_to_text(&body);
        if is_bot_check(&text) {
            return Err(format!(
                "{host} shows a bot check instead of the page, so it can't be read privately. Try another result."
            ));
        }
        return Ok(ToolOutput::text(format!("Page {}:\n\n{text}", f.url)));
    }
    if ct.starts_with("text/") || ct.contains("json") || ct.contains("xml") || ct.is_empty() {
        return Ok(ToolOutput::text(body.into_owned()));
    }
    Err(format!("Unsupported file type ({ct}). Pages, PDFs, text and images are supported."))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn images_are_reencoded_and_bounded() {
        let mut png = Vec::new();
        DynamicImage::new_rgb8(3000, 1500).write_to(&mut Cursor::new(&mut png), ImageFormat::Png).unwrap();
        let (mime, w, h, bytes) = process_image(&png).unwrap();
        assert_eq!((mime.as_str(), w, h), ("image/jpeg", 1280, 640));
        assert!(bytes.starts_with(&[0xFF, 0xD8]));
        assert!(process_image(b"<svg xmlns='http://www.w3.org/2000/svg'/>").is_err());
        assert!(process_image(b"\x89PNG\r\n\x1a\ngarbage").is_err());
    }

    #[test]
    fn focus_is_chosen_or_guessed() {
        assert_eq!(Focus::parse(Some("science"), "anything"), Focus::Science);
        assert_eq!(Focus::parse(Some("coding"), "anything"), Focus::Code);
        assert_eq!(Focus::parse(None, "rust borrow checker error"), Focus::Code);
        assert_eq!(Focus::parse(None, "CRISPR off-target effects study"), Focus::Science);
        assert_eq!(Focus::parse(None, "latest election news"), Focus::News);
        assert_eq!(Focus::parse(None, "best hiking boots"), Focus::General);
        assert_eq!(science_forum("quantum entanglement physics"), Some("physics"));
        assert_eq!(science_forum("protein folding in cells"), Some("biology"));
        assert_eq!(science_forum("best hiking boots"), None);
    }

    #[test]
    fn safe_search_off_refuses_anything_about_children() {
        assert!(Safe::Off.check("adult photography").is_ok());
        assert!(Safe::Off.check("teen model").is_err());
        assert!(Safe::Off.check("Young girls").is_err());
        assert!(Safe::Moderate.check("kids birthday party ideas").is_ok());
        assert_eq!(Safe::parse("off"), Safe::Off);
        assert_eq!(Safe::parse("anything else"), Safe::Moderate);
    }

    #[test]
    fn blocked_terms_match_whole_words_ignoring_case() {
        let list = vec!["Spider".to_string(), "horror movie".to_string(), "  ".to_string()];
        assert_eq!(blocked_term(&list, "giant spider photos"), Some("Spider"));
        assert_eq!(blocked_term(&list, "SPIDERS"), None, "whole words only");
        assert_eq!(blocked_term(&list, "spider-man"), Some("Spider"));
        assert_eq!(blocked_term(&list, "best Horror Movie 2026"), Some("horror movie"));
        assert_eq!(blocked_term(&list, "horror movies"), None);
        assert_eq!(blocked_term(&list, "kittens"), None);
        assert_eq!(blocked_term(&[], "anything"), None);
        assert!(check_blocked(&list, "spider web").unwrap_err().contains("blocked search terms"));
    }

    #[test]
    fn abstracts_are_rebuilt_in_order() {
        let idx = serde_json::json!({ "world": [1], "Hello": [0], "again": [3], "hello": [2] });
        assert_eq!(rebuild_abstract(&idx), "Hello world hello again");
    }

    #[test]
    fn queries_are_cleaned_and_results_ranked() {
        let (q, keys) = keywords("pull up a video of slow mellow music, preferably fairytale anime vibes");
        assert_eq!(q, "slow mellow music fairytale anime");
        assert_eq!(keys, vec!["slow", "mellow", "music", "fairytale", "anime"]);
        let (q, _) = keywords("show me pictures");
        assert_eq!(q, "show me pictures", "a query of only filler is kept as it is");

        let keys = keywords("how to tie a tie").1;
        let mut items = vec![("Ties between communities", ""), ("Weather report", ""), ("How to tie a tie", "Windsor knot")];
        let weak = rank(&mut items, &keys, |i| (i.0, i.1));
        assert!(!weak);
        assert_eq!(items[0].0, "How to tie a tie");
        assert!(!items.iter().any(|i| i.0 == "Weather report"), "non-matches go when real matches exist");

        let mut items = vec![("Weather report", ""), ("Garden tour", "")];
        assert!(rank(&mut items, &keys, |i| (i.0, i.1)), "flagged as weak when nothing matches");
        assert_eq!(items.len(), 2);

        // The rare word decides: "guitar" beats the common "lesson" and "beginner".
        let keys = keywords("guitar lesson beginner").1;
        let mut items = vec![
            ("Latin for Beginners lesson 37", ""),
            ("Latin for Beginners lesson 38", ""),
            ("Latin for Beginners lesson 39", ""),
            ("Guitar 101 lesson 1", ""),
            ("Guitar 101 lesson 1", "a repeat of the same title"),
        ];
        rank(&mut items, &keys, |i| (i.0, i.1));
        assert_eq!(items[0].0, "Guitar 101 lesson 1");
        assert_eq!(items.iter().filter(|i| i.0.starts_with("Guitar")).count(), 1, "repeated titles are dropped");
    }

    #[test]
    fn search_results_are_parsed() {
        let ddg = r#"<div class="result results_links"><h2 class="result__title">
            <a rel="nofollow" class="result__a" href="/l/?uddg=https%3A%2F%2Fscience.nasa.gov%2Fwebb%2F%3Futm_source%3Dx&amp;rut=abc">Webb&#x27;s Mirrors - NASA</a></h2>
            <a class="result__snippet" href="/l/?uddg=x">The <b>mirror</b> is gold.</a></div>
            <div class="result result--ad"><a class="result__a" href="https://duckduckgo.com/y.js?ad=1">Ad</a></div>"#;
        let hits = parse_ddg(ddg);
        assert_eq!(hits.len(), 1, "ads are skipped");
        assert_eq!(hits[0].title, "Webb's Mirrors - NASA");
        assert_eq!(hits[0].url, "https://science.nasa.gov/webb/", "tracking is stripped");
        assert_eq!(hits[0].snippet, "The mirror is gold.");

        let sp = r#"<a class="result-title result-link css-1" href="https://en.wikipedia.org/wiki/JWST" target="_blank"><style>.c{}</style><h2 class="wgl-title">James Webb &amp; co</h2></a><p class="description css-2"><b>Webb&#39;s</b> mirror&nbsp;...</p>"#;
        let hits = parse_startpage(sp);
        assert_eq!(hits.len(), 1);
        assert_eq!((hits[0].title.as_str(), hits[0].url.as_str()), ("James Webb & co", "https://en.wikipedia.org/wiki/JWST"));
        assert_eq!(hits[0].snippet, "Webb's mirror ...");
        assert!(parse_ddg("<html>captcha</html>").is_empty());
        assert!(is_bot_check("One moment, please...\n\nPlease wait while your request is being verified..."));
        assert!(!is_bot_check("A long article about routers and how to verify you are human online. ".repeat(60).as_str()));
    }

    #[test]
    fn percent_decoding() {
        assert_eq!(percent_decode("Armillary_sphere%E2%80%93x"), "Armillary_sphere–x");
        assert_eq!(percent_decode("100%"), "100%");
    }
}

#[cfg(test)]
mod live_tests {
    //! Real requests through a real Tor connection: `cargo test -- --ignored --nocapture`.
    use super::*;
    use crate::net::{find_bundle, isolation_token, Mode, Net, TorConfig, TorManager};
    use std::time::{Duration, Instant};

    pub fn tor_net() -> Net {
        let tor = TorManager::new(None);
        tor.configure(TorConfig {
            bundle: find_bundle(""),
            data_dir: std::env::temp_dir().join("lantern-tor-test"),
            idle_stop: Duration::from_secs(120),
            ..Default::default()
        });
        Net { mode: Mode::Tor, tor, isolation: isolation_token(7) }
    }

    #[test]
    #[ignore]
    fn general_web_timing() {
        let net = tor_net();
        net.tor.ensure(Duration::from_secs(180)).unwrap();
        for (q, f) in [("CRISPR off-target effects study", Focus::Science), ("best budget hiking boots", Focus::General), ("rust borrow checker", Focus::Code)] {
            for (name, url, _) in engines(&net, q, f, Safe::Moderate) {
                let t = Instant::now();
                let r = net.fetch(&url, 3_000_000, "text/html");
                eprintln!("{q} | {name} | {:.1}s | {}", t.elapsed().as_secs_f32(), r.map(|f| format!("{} bytes", f.bytes.len())).unwrap_or_else(|e| e));
            }
        }
    }

    /// Prints what the search tools return for many kinds of requests, to judge relevance by eye.
    #[test]
    #[ignore]
    fn search_quality_survey() {
        let net = tor_net();
        net.tor.ensure(Duration::from_secs(180)).unwrap();
        let images = std::env::var("LANTERN_SURVEY_IMAGES").unwrap_or_default();
        let videos = std::env::var("LANTERN_SURVEY_VIDEOS").unwrap_or_default();
        for q in std::env::var("LANTERN_SURVEY_WEB").unwrap_or_default().split('|').filter(|q| !q.is_empty()) {
            let t = Instant::now();
            let focus = Focus::parse(None, q);
            match web_search(&net, q, 3, focus, Safe::Moderate, &[]) {
                Ok(text) => {
                    let lines: Vec<&str> = text.lines().filter(|l| !l.starts_with("   ")).collect();
                    eprintln!("WEB [{q}] {focus:?} {:.0}s\n  {}", t.elapsed().as_secs_f32(), lines.join("\n  "));
                }
                Err(e) => eprintln!("WEB [{q}] ERROR {e}"),
            }
        }
        for q in images.split('|').filter(|q| !q.is_empty()) {
            let t = Instant::now();
            let r = image_search(&net, q, 4, Focus::parse(None, q), Safe::Moderate, &[]);
            let titles: Vec<String> = r.as_ref().map(|o| o.media.iter().map(|m| m.title.clone()).collect()).unwrap_or_default();
            eprintln!("IMG [{q}] {:.0}s -> {:?}{}", t.elapsed().as_secs_f32(), titles, r.err().unwrap_or_default());
        }
        for q in videos.split('|').filter(|q| !q.is_empty()) {
            let t = Instant::now();
            let r = video_search(&net, q, 4, &[]);
            let titles: Vec<String> = r.as_ref().map(|o| o.media.iter().map(|m| m.title.clone()).collect()).unwrap_or_default();
            eprintln!("VID [{q}] {:.0}s -> {:?}{}", t.elapsed().as_secs_f32(), titles, r.err().unwrap_or_default());
        }
    }

    /// Search, then stream the first result through Tor into the sandboxed player.
    #[test]
    #[ignore]
    fn videos_are_found_and_play_over_tor() {
        let net = tor_net();
        net.tor.ensure(Duration::from_secs(120)).unwrap();
        for q in ["volcano eruption", "cat"] {
            let t = Instant::now();
            let out = video_search(&net, q, 4, &[]).unwrap();
            eprintln!("{q}: {} videos in {:?}", out.media.len(), t.elapsed());
            for m in &out.media {
                eprintln!("   {} | poster {}x{} | {}", m.title, m.width, m.height, m.source_url);
                assert!(m.source_url.starts_with("https://"));
                assert_eq!(m.mime, "video/mp4");
            }
            assert!(!out.media.is_empty(), "{}", out.text);
        }
        let out = video_search(&net, "volcano eruption", 1, &[]).unwrap();
        let url = out.media[0].source_url.clone();
        let n2 = net.clone();
        let src: crate::video::Source = Box::new(move |total, chunk| n2.stream(&url, total, chunk));
        let t = Instant::now();
        let mut p = crate::video::Player::start(src, || {}).unwrap();
        p.set_volume(0.0);
        let (mut frames, mut first) = (0, None);
        while t.elapsed() < Duration::from_secs(60) && frames < 100 {
            if p.take_frame().is_some() {
                frames += 1;
                first.get_or_insert(t.elapsed());
            }
            assert!(p.status().error.is_none(), "{:?}", p.status().error);
            std::thread::sleep(Duration::from_millis(10));
        }
        let st = p.status();
        eprintln!("first picture after {first:?}, {frames} frames, {:.1} MB of {:?} downloaded", st.downloaded as f64 / 1e6, st.total);
        assert!(frames >= 100, "only {frames} frames");
    }

    #[test]
    #[ignore]
    fn every_search_engine_works_over_tor() {
        let net = tor_net();
        net.tor.ensure(Duration::from_secs(120)).unwrap();
        let mut working = 0;
        for (name, url, parse) in engines(&net, "best budget wifi router 2026", Focus::General, Safe::Moderate) {
            let t = Instant::now();
            match net.fetch(&url, 3_000_000, "text/html") {
                Ok(f) => {
                    let hits = parse(&String::from_utf8_lossy(&f.bytes));
                    println!("{name}: {} results in {:?}", hits.len(), t.elapsed());
                    for h in hits.iter().take(3) {
                        println!("   {} | {}\n     {}", h.title, h.url, h.snippet);
                    }
                    working += !hits.is_empty() as usize;
                }
                Err(e) => println!("{name}: {e}"),
            }
        }
        assert!(working >= 2, "at least two engines should answer");
        net.tor.stop();
    }

    #[test]
    #[ignore]
    fn many_kinds_of_search() {
        let net = tor_net();
        let queries = [
            "latest news this week",
            "how to reset windows 11 network settings",
            "\"Ryzen 7 5800U\" benchmark",
            "معلومات عن تلسكوب جيمس ويب",
            "qzxvbnmplk wprtsdfgh",
        ];
        for q in queries {
            let t = Instant::now();
            match web_search(&net, q, 4, Focus::General, Safe::Moderate, &[]) {
                Ok(text) => println!("--- {q} ({:?})\n{text}\n", t.elapsed()),
                Err(e) => println!("--- {q} ({:?}) ERROR {e}\n", t.elapsed()),
            }
        }
        net.tor.stop();
    }

    #[test]
    #[ignore]
    fn search_images_and_articles_over_tor() {
        let net = tor_net();
        let t = Instant::now();
        let text = web_search(&net, "armillary sphere", 3, Focus::General, Safe::Moderate, &[]).unwrap();
        println!("web_search in {:?}:\n{text}\n", t.elapsed());
        assert!(text.contains("DuckDuckGo (onion)") && text.contains("https://"));

        let t = Instant::now();
        let out = image_search(&net, "astronomy instruments", 4, Focus::General, Safe::Moderate, &[]).unwrap();
        println!("image_search in {:?}:\n{}", t.elapsed(), out.text);
        for m in &out.media {
            println!("  {}x{} {} {} bytes  source {}", m.width, m.height, m.mime, m.bytes.len(), m.source_url);
            assert!(m.width.max(m.height) <= 1280);
            assert!(!m.source_url.contains("utm_"), "tracking must be stripped");
        }
        assert!(out.media.len() >= 2);

        let page = fetch_url(&net, "https://en.wikipedia.org/wiki/Astrolabe").unwrap();
        println!("fetch_url article: {} chars", page.text.len());
        assert!(page.text.to_lowercase().contains("astrolabe"));
        net.tor.stop();
    }
}
