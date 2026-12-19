//! Search aggregator building blocks: result parsing, query rendering, dedupe.

use crate::config::Channel;
use regex::Regex;
use serde::Serialize;
use std::collections::HashSet;

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize)]
pub struct SearchResult {
    pub server: String,
    pub channel: String,
    pub bot: String,
    pub pack: u32,
    pub size: String,
    pub name: String,
}

/// Per-channel parser built from the config's `result_pattern`.
pub struct ResultParser {
    re: Regex,
}

impl ResultParser {
    pub fn new(channel: &Channel) -> Result<Self, regex::Error> {
        Ok(Self {
            re: Regex::new(&channel.result_pattern)?,
        })
    }

    /// Parse one bot message line into a result (None if it doesn't match).
    pub fn parse(
        &self,
        server: &str,
        channel: &str,
        bot: &str,
        text: &str,
    ) -> Option<SearchResult> {
        let clean = strip_formatting(text);
        let c = self.re.captures(clean.trim())?;
        Some(SearchResult {
            server: server.into(),
            channel: channel.into(),
            bot: bot.into(),
            pack: c.name("pack")?.as_str().parse().ok()?,
            size: c.name("size")?.as_str().trim().into(),
            name: c.name("name")?.as_str().trim().into(),
        })
    }
}

/// Render the channel's search command template for a query.
pub fn render_command(template: &str, query: &str) -> String {
    template.replace("{query}", query.trim())
}

/// Remove IRC colour (\x03NN,MM), bold, underline, reverse, reset codes.
pub fn strip_formatting(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut it = s.chars().peekable();
    while let Some(c) = it.next() {
        match c {
            '\x02' | '\x0f' | '\x16' | '\x1d' | '\x1f' => {}
            '\x03' => {
                let mut n = 0;
                while n < 2 && it.peek().is_some_and(|d| d.is_ascii_digit()) {
                    it.next();
                    n += 1;
                }
                if n > 0 && it.peek() == Some(&',') {
                    let mut look = it.clone();
                    look.next();
                    if look.peek().is_some_and(|d| d.is_ascii_digit()) {
                        it.next();
                        let mut m = 0;
                        while m < 2 && it.peek().is_some_and(|d| d.is_ascii_digit()) {
                            it.next();
                            m += 1;
                        }
                    }
                }
            }
            _ => out.push(c),
        }
    }
    out
}

/// Does `name` contain every word of `query`? Case-insensitive; `.`, `_`, `-` count as spaces, so
/// "big buck" matches "Big.Buck.Bunny.mkv". An empty query matches everything.
pub fn matches_query(name: &str, query: &str) -> bool {
    let norm = |s: &str| s.to_lowercase().replace(['.', '_', '-'], " ");
    let name = norm(name);
    norm(query).split_whitespace().all(|w| name.contains(w))
}

/// Drop duplicates (same server, bot, pack), keeping first occurrence.
pub fn dedupe(results: Vec<SearchResult>) -> Vec<SearchResult> {
    let mut seen = HashSet::new();
    results
        .into_iter()
        .filter(|r| seen.insert((r.server.clone(), r.bot.clone(), r.pack)))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matches_query_words() {
        assert!(matches_query("Big.Buck.Bunny.2008.1080p.mkv", "big buck"));
        assert!(matches_query(
            "Big.Buck.Bunny.2008.1080p.mkv",
            "BUNNY 1080p"
        ));
        assert!(matches_query("Big_Band-Live.mp3", "band live"));
        assert!(matches_query("anything", "  "));
        // reply to somebody else's search: unrelated word -> dropped
        assert!(!matches_query("Sintel.2010.720p.mkv", "big buck"));
        assert!(!matches_query("Big.Buck.Bunny.mkv", "big sintel"));
    }
    use crate::config::Search;

    fn chan() -> Channel {
        Channel {
            name: "#movies".into(),
            search: Search {
                command: "@find {query}".into(),
                reply: "channel".into(),
                match_query: true,
            },
            result_pattern: r"xdcc send #(?P<pack>\d+)\s+\[(?P<size>[^\]]+)\]\s+(?P<name>.+)$"
                .into(),
        }
    }

    #[test]
    fn parses_result() {
        let p = ResultParser::new(&chan()).unwrap();
        let r = p
            .parse(
                "local",
                "#movies",
                "MovieBot",
                "/msg MovieBot xdcc send #3  [4.0MB] Some.Movie.mkv",
            )
            .unwrap();
        assert_eq!(r.pack, 3);
        assert_eq!(r.size, "4.0MB");
        assert_eq!(r.name, "Some.Movie.mkv");
        assert!(p.parse("local", "#movies", "b", "hello world").is_none());
    }

    #[test]
    fn strips_colors() {
        assert_eq!(
            strip_formatting("\x0304,01#1\x03 \x02bold\x0f x"),
            "#1 bold x"
        );
        assert_eq!(strip_formatting("\x033,a"), ",a");
    }

    #[test]
    fn renders_and_dedupes() {
        assert_eq!(
            render_command("@find {query}", " foo bar "),
            "@find foo bar"
        );
        let p = ResultParser::new(&chan()).unwrap();
        let l = "xdcc send #1 [1MB] a";
        let a = p.parse("s", "#c", "B", l).unwrap();
        let v = dedupe(vec![a.clone(), a]);
        assert_eq!(v.len(), 1);
    }
}
