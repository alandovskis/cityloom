//! The factory's `**Factory · <record>**` comments.

/// A Linear comment, as read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Comment {
    pub id: String,
    pub author: String,
    /// Milliseconds since the Unix epoch; records are ordered by it.
    pub created_at: i64,
    pub body: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Flow {
    Code,
    Docs,
    Tests,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Verdict {
    Pass,
    Findings,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RecordKind {
    TriageFeasible {
        flow: Flow,
    },
    Plan,
    Red {
        sha: String,
    },
    Green {
        sha: String,
        fixes_rejection: Vec<u32>,
    },
    Docs {
        sha: String,
    },
    Tests {
        sha: String,
    },
    Review {
        k: u32,
        verdict: Verdict,
        sha: String,
    },
    Pr {
        url: String,
    },
    /// An empty `sha` means the header carried no valid sha; it still counts, since it only stops.
    Judging {
        sha: String,
    },
    JudgingVoid {
        sha: String,
    },
    Accepted {
        sha: String,
    },
    Rejected {
        k: u32,
        sha: String,
    },
    /// An empty `sha` means the header carried no valid sha; it still counts, since it only stops.
    Deferred {
        sha: String,
    },
    Merged {
        url: String,
        sha: String,
    },
    Deployed {
        url: String,
    },
    HandedBack {
        station: String,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Record {
    pub comment_id: String,
    pub author: String,
    /// Milliseconds since the Unix epoch; records are ordered by it.
    pub created_at: i64,
    pub kind: RecordKind,
}

const HEADER_START: &str = "**Factory \u{b7} ";

/// Reads a comment as a record, from its first line only. Anything that is
/// not exactly a header of the README's table gives `None`.
pub fn parse_record(c: &Comment) -> Option<Record> {
    let mut lines = c.body.lines();
    let first = lines.next()?.trim_end();
    let rest = first.strip_prefix(HEADER_START)?;
    let (name, tail) = rest.split_once("**")?;
    let tail = tail.trim();

    let kind = match name {
        "triage: feasible" => RecordKind::TriageFeasible { flow: flow_of(lines.find(|l| !l.trim().is_empty())) },
        "plan" => RecordKind::Plan,
        "red" => RecordKind::Red { sha: sha(tail)? },
        "green" => RecordKind::Green { sha: sha(tail)?, fixes_rejection: fixes_rejection(lines) },
        "docs" => RecordKind::Docs { sha: sha(tail)? },
        "tests" => RecordKind::Tests { sha: sha(tail)? },
        "PR" => RecordKind::Pr { url: word(tail)? },
        "judging" => RecordKind::Judging { sha: sha(tail).unwrap_or_default() },
        "judging void" => RecordKind::JudgingVoid { sha: sha(tail)? },
        "accepted" => RecordKind::Accepted { sha: sha(tail)? },
        "deferred" => RecordKind::Deferred { sha: sha(tail).unwrap_or_default() },
        "merged" => {
            let (url, sha_part) = tail.split_once(' ')?;
            RecordKind::Merged { url: word(url)?, sha: sha(sha_part.trim())? }
        }
        "deployed" => RecordKind::Deployed { url: word(tail)? },
        "handed back" => {
            let station = tail.strip_prefix('(')?.strip_suffix(')')?;
            if station.is_empty() {
                return None;
            }
            RecordKind::HandedBack { station: station.to_string() }
        }
        _ => {
            if let Some(k) = name.strip_prefix("rejected ") {
                RecordKind::Rejected { k: number(k)?, sha: sha(tail)? }
            } else {
                let r = name.strip_prefix("review ")?;
                let (k, verdict) = r.split_once(": ")?;
                let verdict = match verdict {
                    "pass" => Verdict::Pass,
                    "findings" => Verdict::Findings,
                    _ => return None,
                };
                RecordKind::Review { k: number(k)?, verdict, sha: sha(tail)? }
            }
        }
    };

    Some(Record { comment_id: c.id.clone(), author: c.author.clone(), created_at: c.created_at, kind })
}

/// A record without a `Flow:` line is `code`, as the README says.
fn flow_of(line: Option<&str>) -> Flow {
    match line.map(str::trim) {
        Some("Flow: docs") => Flow::Docs,
        Some("Flow: tests") => Flow::Tests,
        _ => Flow::Code,
    }
}

/// The `Fixes rejection: <k>` lines directly under the header; the first
/// other non-blank line ends them.
fn fixes_rejection<'a>(lines: impl Iterator<Item = &'a str>) -> Vec<u32> {
    lines.map(str::trim).filter(|l| !l.is_empty()).map_while(|l| number(l.strip_prefix("Fixes rejection: ")?)).collect()
}

fn number(s: &str) -> Option<u32> {
    if s.is_empty() || !s.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    s.parse().ok()
}

/// A sha in backticks, the only thing on the rest of the line.
fn sha(s: &str) -> Option<String> {
    let inner = s.strip_prefix('`')?.strip_suffix('`')?;
    if inner.is_empty() || !inner.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    Some(inner.to_string())
}

/// One token with no whitespace (a URL).
fn word(s: &str) -> Option<String> {
    if s.is_empty() || s.contains(char::is_whitespace) {
        return None;
    }
    Some(s.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(body: &str) -> Option<RecordKind> {
        parse_record(&Comment { id: "c1".into(), author: "bot".into(), created_at: 7, body: body.into() }).map(|r| r.kind)
    }

    fn s(x: &str) -> String {
        x.to_string()
    }

    #[test]
    fn parses_every_header_of_the_readme_table() {
        assert_eq!(parse("**Factory \u{b7} triage: feasible**\nFlow: tests\nhow to build"), Some(RecordKind::TriageFeasible { flow: Flow::Tests }));
        assert_eq!(parse("**Factory \u{b7} triage: feasible**\n\nFlow: docs\n"), Some(RecordKind::TriageFeasible { flow: Flow::Docs }));
        assert_eq!(parse("**Factory \u{b7} triage: feasible**\nhow to build"), Some(RecordKind::TriageFeasible { flow: Flow::Code }));
        assert_eq!(parse("**Factory \u{b7} plan**\n# Plan"), Some(RecordKind::Plan));
        assert_eq!(parse("**Factory \u{b7} red** `abc123`\nreport"), Some(RecordKind::Red { sha: s("abc123") }));
        assert_eq!(parse("**Factory \u{b7} green** `abc123`"), Some(RecordKind::Green { sha: s("abc123"), fixes_rejection: vec![] }));
        assert_eq!(parse("**Factory \u{b7} docs** `abc123`"), Some(RecordKind::Docs { sha: s("abc123") }));
        assert_eq!(parse("**Factory \u{b7} tests** `abc123`"), Some(RecordKind::Tests { sha: s("abc123") }));
        assert_eq!(parse("**Factory \u{b7} review 1: pass** `abc123`"), Some(RecordKind::Review { k: 1, verdict: Verdict::Pass, sha: s("abc123") }));
        assert_eq!(
            parse("**Factory \u{b7} review 2: findings** `abc123`\n- a finding"),
            Some(RecordKind::Review { k: 2, verdict: Verdict::Findings, sha: s("abc123") })
        );
        assert_eq!(parse("**Factory \u{b7} PR** https://github.com/o/r/pull/9"), Some(RecordKind::Pr { url: s("https://github.com/o/r/pull/9") }));
        assert_eq!(parse("**Factory \u{b7} judging** `abc123`"), Some(RecordKind::Judging { sha: s("abc123") }));
        assert_eq!(parse("**Factory \u{b7} judging void** `abc123`"), Some(RecordKind::JudgingVoid { sha: s("abc123") }));
        assert_eq!(parse("**Factory \u{b7} accepted** `abc123`\nverdict"), Some(RecordKind::Accepted { sha: s("abc123") }));
        assert_eq!(parse("**Factory \u{b7} rejected 3** `abc123`\nfindings"), Some(RecordKind::Rejected { k: 3, sha: s("abc123") }));
        assert_eq!(parse("**Factory \u{b7} deferred** `abc123`"), Some(RecordKind::Deferred { sha: s("abc123") }));
        assert_eq!(
            parse("**Factory \u{b7} merged** https://github.com/o/r/pull/9 `def456`"),
            Some(RecordKind::Merged { url: s("https://github.com/o/r/pull/9"), sha: s("def456") })
        );
        assert_eq!(
            parse("**Factory \u{b7} deployed** https://github.com/o/r/actions/runs/1"),
            Some(RecordKind::Deployed { url: s("https://github.com/o/r/actions/runs/1") })
        );
        assert_eq!(parse("**Factory \u{b7} handed back** (build)\nwhy"), Some(RecordKind::HandedBack { station: s("build") }));
    }

    #[test]
    fn the_record_keeps_the_comments_id_author_and_time() {
        let r = parse_record(&Comment { id: "c9".into(), author: "alex".into(), created_at: 42, body: "**Factory \u{b7} plan**".into() }).unwrap();
        assert_eq!((r.comment_id.as_str(), r.author.as_str(), r.created_at), ("c9", "alex", 42));
    }

    #[test]
    fn green_reads_only_fixes_lines_directly_under_the_header() {
        assert_eq!(
            parse("**Factory \u{b7} green** `abc123`\nFixes rejection: 1\nFixes rejection: 2\nreport"),
            Some(RecordKind::Green { sha: s("abc123"), fixes_rejection: vec![1, 2] })
        );
        assert_eq!(
            parse("**Factory \u{b7} green** `abc123`\nreport\nFixes rejection: 1"),
            Some(RecordKind::Green { sha: s("abc123"), fixes_rejection: vec![] })
        );
    }

    #[test]
    fn deferred_and_judging_parse_without_a_valid_sha() {
        let deferred = Some(RecordKind::Deferred { sha: String::new() });
        let judging = Some(RecordKind::Judging { sha: String::new() });
        assert_eq!(parse("**Factory \u{b7} deferred**"), deferred);
        assert_eq!(parse("**Factory \u{b7} deferred** because I said so"), deferred);
        assert_eq!(parse("**Factory \u{b7} judging**"), judging);
        assert_eq!(parse("**Factory \u{b7} deferred** `abc123`"), Some(RecordKind::Deferred { sha: s("abc123") }));
        assert_eq!(parse("**Factory \u{b7} accepted**"), None);
    }

    #[test]
    fn not_a_record_returns_none() {
        for body in [
            "",
            "   ",
            "Factory \u{b7} plan",
            "**Factory \u{b7} plan",
            "**Factory \u{2022} plan**",
            "**Factory - plan**",
            "**Factory \u{b7} **",
            "**Factory \u{b7} unknown**",
            "intro\n**Factory \u{b7} plan**",
            "**Factory \u{b7} red**",
            "**Factory \u{b7} red** ``",
            "**Factory \u{b7} red** abc123",
            "**Factory \u{b7} review x: pass** `abc`",
            "**Factory \u{b7} review 1: maybe** `abc`",
            "**Factory \u{b7} rejected** `abc`",
            "**Factory \u{b7} handed back**",
        ] {
            assert_eq!(parse(body), None, "{body:?}");
        }
    }
}
