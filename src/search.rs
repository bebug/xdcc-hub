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
    /// Why the file name looks dangerous (executable type, double extension), if it does.
    pub risky: Option<String>,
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
            // a `bot` group in the pattern names the bot that actually serves the pack
            bot: c
                .name("bot")
                .map(|m| m.as_str().trim())
                .filter(|b| !b.is_empty())
                .unwrap_or(bot)
                .into(),
            pack: c.name("pack")?.as_str().parse().ok()?,
            size: c.name("size")?.as_str().trim().into(),
            name: c.name("name")?.as_str().trim().into(),
            risky: crate::risk::risk(c.name("name")?.as_str().trim()),
        })
    }
}

/// Render the channel's search command template for a query.
pub fn render_command(template: &str, query: &str) -> String {
    // S4: a query can never end the line and start another command
    template.replace("{query}", query.replace(['\r', '\n', '\0'], " ").trim())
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
            key: None,
            join_only: false,
            name: "#movies".into(),
            search: Search {
                command: "!s {query}".into(),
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
        assert_eq!(render_command("!s {query}", " foo bar "), "!s foo bar");
        let p = ResultParser::new(&chan()).unwrap();
        let l = "xdcc send #1 [1MB] a";
        let a = p.parse("s", "#c", "B", l).unwrap();
        let v = dedupe(vec![a.clone(), a]);
        assert_eq!(v.len(), 1);
    }

    /// The patterns of the personal `config.json` (git-ignored; test is skipped if it is absent)
    /// against sample lines copied from real search answers. No network involved.
    #[test]
    fn personal_config_patterns_parse_real_sample_lines() {
        let path = concat!(env!("CARGO_MANIFEST_DIR"), "/config.json");
        let Ok(cfg) = crate::config::Config::load(std::path::Path::new(path)) else {
            eprintln!("no config.json: skipped");
            return;
        };
        let parse = |server: &str, chan: &str, sender: &str, line: &str| {
            let s = cfg.servers.iter().find(|s| s.id == server)?;
            let c = s.channels.iter().find(|c| c.name == chan)?;
            ResultParser::new(c)
                .unwrap()
                .parse(server, chan, sender, line)
        };
        let hit = |r: Option<SearchResult>| r.map(|r| (r.bot, r.pack, r.size, r.name));
        let t = |a: &str, b: u32, c: &str, d: &str| {
            Some((a.to_string(), b, c.to_string(), d.to_string()))
        };

        // rizon: the pack lives on the bot named in the command, not on the answering "[EWG]-L0VE"
        let r = |l| hit(parse("rizon", "#elite-chat", "[EWG]-L0VE", l));
        assert_eq!(
            r(
                "  VA-Test_ADOS-2_Vol._3-(EA004D)-WEB-2025-TR  (Command:  /msg [EWG]MArchive XDCC SEND #55682  ) Gets: 1 Size: 97.9M"
            ),
            t(
                "[EWG]MArchive",
                55682,
                "97.9M",
                "VA-Test_ADOS-2_Vol._3-(EA004D)-WEB-2025-TR"
            )
        );
        assert_eq!(
            r(
                "   [ irc.coreirc.net ] blabla Test S05E07 1080p WEB h264-EDITH  (Command:  /msg windoxDCC XDCC SEND #302627  ) Gets: 0 Size: 2.1G "
            ),
            None,
            "packs of a bot on another network cannot be requested here"
        );
        assert_eq!(r("  ELiTEWAREZ Search for test "), None);
        assert_eq!(
            r("[Grp] Some.Show.S01E01.mkv  (Command: /msg Bot1 XDCC SEND #7 ) Gets: 3 Size: 1.2G"),
            t("Bot1", 7, "1.2G", "[Grp] Some.Show.S01E01.mkv"),
            "a name may start with [Group]"
        );

        // abandoned: bot name in "-( Command: /MSG bot XDCC SEND #n )"
        let z = |l| hit(parse("abandoned", "#zw-chat", "[o_0]", l));
        assert_eq!(
            z(
                "        4x [296M] blabla.(2026).FLAC.88.tar -( Command: /MSG Zombie-AI XDCC SEND #640 )"
            ),
            t("Zombie-AI", 640, "296M", "blabla.(2026).FLAC.88.tar")
        );
        assert_eq!(
            z(
                "3x [1.5G] blabla.2015.1080p.BluRay.HEVC.x265.5.1-BONE.tar -( Command: /MSG Zombie-Grimes XDCC SEND #482 )"
            ),
            t(
                "Zombie-Grimes",
                482,
                "1.5G",
                "blabla.2015.1080p.BluRay.HEVC.x265.5.1-BONE.tar"
            )
        );
        assert_eq!(
            z(" 1).                            (Zombie-AI - Used: 0/10 Speed: 0B/s)"),
            None
        );
        assert_eq!(z(" ________________________________________________"), None);

        // abandoned #porn-chat / #porn-hq: [P]-[HQ]-Search, bot name in brackets
        for chan in ["#porn-chat", "#porn-hq"] {
            let ph = |l| hit(parse("abandoned", chan, "[P]-[HQ]-Search", l));
            assert_eq!(
                ph(
                    "[#1] PrimalFetish.22.08.18.Casey.Calvert.XXX.1080p.MP4-MaMi (5 gets -#- 532MB) Added: 15mins 34secs ago ooO( /msg [PhQ]-ReQuests XDCC SEND #63 )"
                ),
                t(
                    "[PhQ]-ReQuests",
                    63,
                    "532MB",
                    "PrimalFetish.22.08.18.Casey.Calvert.XXX.1080p.MP4-MaMi"
                ),
                "{chan}"
            );
            assert_eq!(
                ph(
                    "[#2] X-Art.26.07.02.Kitty.Wild.And.Maya.Sinn.The.Only.Way.Is.Up.XXX.1080p.MP4-NBQ (3 gets -#- 2.1GB) Added: 15mins 27secs ago ooO( /msg [PhQ]-ReQuests XDCC SEND #68 )"
                ),
                t(
                    "[PhQ]-ReQuests",
                    68,
                    "2.1GB",
                    "X-Art.26.07.02.Kitty.Wild.And.Maya.Sinn.The.Only.Way.Is.Up.XXX.1080p.MP4-NBQ"
                ),
                "{chan}"
            );
            assert_eq!(ph("No results found."), None);
        }

        // scenep2p: TS-Search answers by notice, the bot name has pipes ("TS-APP|TW|REN")
        let sp = |l| hit(parse("scenep2p", "#The.Lounge", "TS-Search", l));
        assert_eq!(
            sp(
                "( 2x [709M] Avengers.Assemble.S01E09.720p.WEB.H264-BRAVERY.mkv ) ( /msg TS-APP|TW|REN xdcc send #4400 ) ( Used: 0/10 Avg: 0KB/s )"
            ),
            t(
                "TS-APP|TW|REN",
                4400,
                "709M",
                "Avengers.Assemble.S01E09.720p.WEB.H264-BRAVERY.mkv"
            )
        );
        assert_eq!(
            sp(
                "( 2x [244M] Avengers.Assemble.S01E18.1080p.HEVC.x265-MeGusta.mkv ) ( /msg TS-APP|TW|REN xdcc send #846 ) ( Used: 0/10 Avg: 0KB/s )"
            ),
            t(
                "TS-APP|TW|REN",
                846,
                "244M",
                "Avengers.Assemble.S01E18.1080p.HEVC.x265-MeGusta.mkv"
            )
        );
        assert_eq!(sp("No results found for 'xyz'"), None);

        // abjects: databeast and BotReign (bot names with | and no #)
        let b = |l| hit(parse("abjects", "#beast-chat", "databeast", l));
        assert_eq!(
            b(
                "(2.2G) blabla.2017.German.AC3.DL.1080p.BluRay.x265-FuN.mkv (33x) /msg BEAST-X-ABYSS xdcc send #522"
            ),
            t(
                "BEAST-X-ABYSS",
                522,
                "2.2G",
                "blabla.2017.German.AC3.DL.1080p.BluRay.x265-FuN.mkv"
            )
        );
        assert_eq!(b("SEARCH RESULTS LIMITED TO 100 PACKS"), None);
        let m = |l| hit(parse("abjects", "#mg-chat", "BotReign", l));
        assert_eq!(
            m(
                "001)   0x | 2.2G | afo-thegreatest-0101-720-web.mkv | /msg [MG]-X265|US|S|What XDCC SEND 62 | Used: 17.16% 3/10 avg: 4.35MiB/s (1m37s ago) "
            ),
            t(
                "[MG]-X265|US|S|What",
                62,
                "2.2G",
                "afo-thegreatest-0101-720-web.mkv"
            )
        );
        assert_eq!(
            m(
                "003)   0x | 1.4G | afo-thegreatest-0103-720-web.mkv | /msg [MG]-X265|EU|S|GranddadPurple XDCC SEND 156 | Used: 48.38% 2/10 avg: 22.69MiB/s (1m46s ago)"
            ),
            t(
                "[MG]-X265|EU|S|GranddadPurple",
                156,
                "1.4G",
                "afo-thegreatest-0103-720-web.mkv"
            )
        );
        // the two abjects patterns do not match each other's lines (private replies are attributed by pattern)
        assert_eq!(
            hit(parse(
                "abjects",
                "#beast-chat",
                "x",
                "001)   0x | 2.2G | a.mkv | /msg B XDCC SEND 1 | Used: 1%"
            )),
            None
        );
        assert_eq!(
            hit(parse(
                "abjects",
                "#mg-chat",
                "x",
                "(2.2G) a.mkv (3x) /msg B xdcc send #1"
            )),
            None
        );
    }

    /// `bot` group in the pattern overrides the nick that sent the line; without it the sender is used.
    #[test]
    fn bot_group_overrides_the_sender() {
        let mut c = chan();
        c.result_pattern = r"(?P<pack>\d+) (?P<size>\S+) (?P<name>\S+) via (?P<bot>\S+)".into();
        let p = ResultParser::new(&c).unwrap();
        let r = p
            .parse("s", "#movies", "SearchBot", "5 1M f.mkv via RealBot")
            .unwrap();
        assert_eq!(r.bot, "RealBot");
        c.result_pattern = r"(?P<pack>\d+) (?P<size>\S+) (?P<name>\S+)".into();
        let r = ResultParser::new(&c)
            .unwrap()
            .parse("s", "#movies", "SearchBot", "5 1M f.mkv")
            .unwrap();
        assert_eq!(r.bot, "SearchBot");
    }
}
