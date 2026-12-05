//! The planner's reply and the plan's checks: factory-plan's step 3, without
//! the posting. The plan is model output, so it is data: headings count only
//! at a line's start outside a code fence, and a problem names a section, never
//! quoting more than a short heading.

use crate::triage::Flow;

/// What the planner answered: one question, or a plan.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Reply {
    Question(String),
    Plan(String),
}

/// A question is a first non-blank line starting `QUESTION:`; anything else
/// is a plan. Blank text, and a question with no words, are errors.
pub fn parse_reply(text: &str) -> Result<Reply, String> {
    let Some(first) = text.lines().find(|line| !line.trim().is_empty()) else {
        return Err("the reply is blank".to_string());
    };
    match first.trim().strip_prefix("QUESTION:") {
        Some(question) if question.trim().is_empty() => Err("the reply's question is empty".to_string()),
        Some(question) => Ok(Reply::Question(question.trim().to_string())),
        None => Ok(Reply::Plan(text.to_string())),
    }
}

/// The `## ` headings a flow's plan must have, in order.
fn required(flow: Flow) -> &'static [&'static str] {
    match flow {
        Flow::Code => &["Change", "Where", "Slice dependencies", "Tests", "Strings", "Release", "Out of scope"],
        Flow::Docs => &["Change", "Where", "Facts", "Translation", "Out of scope"],
        Flow::Tests => &["Change", "Where", "Tests", "Faults", "Release", "Out of scope"],
    }
}

struct Section<'a> {
    heading: &'a str,
    body: Vec<&'a str>,
}

fn is_fence(line: &str) -> bool {
    let line = line.trim_start();
    line.starts_with("```") || line.starts_with("~~~")
}

/// The `## ` sections of a plan, and whether a code fence is left open.
fn sections(plan: &str) -> (Vec<Section<'_>>, bool) {
    let mut found: Vec<Section> = Vec::new();
    let mut in_fence = false;
    for line in plan.lines() {
        if is_fence(line) {
            in_fence = !in_fence;
        } else if !in_fence && let Some(heading) = line.strip_prefix("## ") {
            found.push(Section { heading: heading.trim(), body: Vec::new() });
            continue;
        }
        if let Some(section) = found.last_mut() {
            section.body.push(line);
        }
    }
    (found, in_fence)
}

fn item_start(line: &str) -> bool {
    let line = line.trim_start();
    if line.starts_with("- ") || line.starts_with("* ") {
        return true;
    }
    let digits = line.chars().take_while(char::is_ascii_digit).count();
    digits > 0 && line[digits..].starts_with(". ")
}

/// The list items outside code fences, each with its continuation lines.
fn items(body: &[&str]) -> Vec<String> {
    let mut found: Vec<String> = Vec::new();
    let mut in_fence = false;
    let mut open = false;
    for line in body {
        if is_fence(line) {
            in_fence = !in_fence;
            open = false;
        } else if in_fence {
        } else if item_start(line) {
            found.push(line.trim().to_string());
            open = true;
        } else if line.trim().is_empty() {
            open = false;
        } else if open && let Some(last) = found.last_mut() {
            last.push(' ');
            last.push_str(line.trim());
        }
    }
    found
}

fn has_content(body: &[&str]) -> bool {
    body.iter().any(|line| !line.trim().is_empty())
}

fn mentions(text: &str, word: &str) -> bool {
    text.to_lowercase().contains(&word.to_lowercase())
}

/// A word that looks like a file: a path, or a name with an extension.
fn names_a_file(item: &str) -> bool {
    item.split_whitespace().any(|token| {
        let token = token.trim_matches(|c: char| "`,;:()[]\"'".contains(c));
        let token = token.trim_end_matches('.');
        if token.contains('/') {
            return true;
        }
        token.rsplit_once('.').is_some_and(|(name, ext)| !name.is_empty() && !ext.is_empty() && ext.chars().all(|c| c.is_ascii_alphanumeric()))
    })
}

/// A heading short enough to show: plan text is data.
fn shown(heading: &str) -> String {
    let short: String = heading.chars().take(30).collect();
    if short.len() < heading.len() { format!("{short}...") } else { short }
}

/// The problems of a plan for a flow; empty means it passes.
pub fn check_plan(flow: Flow, plan: &str) -> Vec<String> {
    let (found, open_fence) = sections(plan);
    let wanted = required(flow);
    let mut problems = Vec::new();
    if open_fence {
        problems.push("a code fence is never closed".to_string());
    }
    for name in wanted {
        match found.iter().filter(|s| s.heading == *name).count() {
            0 => problems.push(format!("## {name} is missing")),
            1 => {}
            _ => problems.push(format!("## {name} appears more than once")),
        }
    }
    for section in &found {
        if !wanted.contains(&section.heading) {
            problems.push(format!("unexpected heading ## {}", shown(section.heading)));
        }
    }
    if problems.is_empty() && found.iter().map(|s| s.heading).ne(wanted.iter().copied()) {
        problems.push("the headings are out of order".to_string());
    }
    if !problems.is_empty() {
        return problems;
    }
    for section in &found {
        section_problems(flow, section, &mut problems);
    }
    problems
}

fn section_problems(flow: Flow, section: &Section, problems: &mut Vec<String>) {
    let name = section.heading;
    let body = &section.body;
    let listed = items(body);
    let mut need = |ok: bool, what: &str| {
        if !ok {
            problems.push(format!("## {name} {what}"));
        }
    };
    match name {
        "Change" | "Where" | "Strings" | "Translation" | "Out of scope" => {
            need(has_content(body), "is empty");
        }
        "Slice dependencies" => {
            let none = body.iter().find(|line| !line.trim().is_empty()).is_some_and(|line| line.trim().to_lowercase().starts_with("none"));
            if !none {
                need(!listed.is_empty(), "must say None or list its dependencies");
                need(
                    listed.iter().all(|i| ["ALLOWED", "EXCEPTIONS", "SLICES"].iter().any(|t| i.contains(t))),
                    "has a line that names none of ALLOWED, EXCEPTIONS, SLICES",
                );
            }
        }
        "Tests" => need(!listed.is_empty(), "must list at least one test"),
        "Facts" => {
            need(!listed.is_empty(), "must list at least one fact");
            need(listed.iter().all(|i| names_a_file(i)), "has a fact that names no file");
        }
        "Faults" => {
            let blocks = body.iter().filter(|line| line.trim_start().starts_with("```json")).count();
            need(blocks == 1, "must hold exactly one json block");
        }
        "Release" => {
            let text = body.join("\n");
            if flow == Flow::Tests {
                need(mentions(&text, "patch"), "must say patch");
            } else {
                need(mentions(&text, "minor") || mentions(&text, "patch"), "must say minor or patch");
            }
        }
        _ => {}
    }
    if flow == Flow::Docs && name == "Where" {
        let text = body.join("\n");
        need(text.contains("website/docs/") && text.contains("website/i18n/fr-CA/"), "must give both the English and the fr-CA path");
    }
}

/// Whether a `## Tests` item names a browser test.
pub fn has_browser_test(plan: &str) -> bool {
    let (found, _) = sections(plan);
    found
        .iter()
        .filter(|s| s.heading == "Tests")
        .flat_map(|s| items(&s.body))
        .any(|item| mentions(&item, "browser") || mentions(&item, "playwright") || mentions(&item, "tests/e2e/"))
}

#[cfg(test)]
mod tests {
    use super::*;

    const CODE: &str = "## Change\nOne thing.\n\n## Where\nsrc/a.rs\n\n## Slice dependencies\nNone\n\n## Tests\n- model: a.rs, a_test\n\n## Strings\nNone\n\n## Release\npatch, a fix\n\n## Out of scope\nNothing\n";
    const DOCS: &str = "## Change\nA page.\n\n## Where\n- website/docs/a.md and website/i18n/fr-CA/docusaurus-plugin-content-docs/current/a.md\n\n## Facts\n- It is so: src/a.rs\n\n## Translation\nNothing new\n\n## Out of scope\nNothing\n";
    const TESTS: &str = "## Change\nA test.\n\n## Where\ntests/a.rs\n\n## Tests\n- model: a.rs, a_test\n\n## Faults\n```json\n{ \"rust\": [] }\n```\n\n## Release\npatch\n\n## Out of scope\nNothing\n";

    fn replace(plan: &str, from: &str, to: &str) -> String {
        assert!(plan.contains(from));
        plan.replacen(from, to, 1)
    }

    fn has(problems: &[String], word: &str) -> bool {
        problems.iter().any(|p| p.contains(word))
    }

    // parse_reply

    #[test]
    fn a_question_line_is_a_question() {
        assert_eq!(parse_reply("\n  QUESTION: Which page?\nmore"), Ok(Reply::Question("Which page?".to_string())));
    }

    #[test]
    fn a_question_later_in_the_text_is_not_a_question() {
        let text = "## Change\nQUESTION: x\n";
        assert_eq!(parse_reply(text), Ok(Reply::Plan(text.to_string())));
    }

    #[test]
    fn blank_text_is_an_error() {
        assert!(parse_reply(" \n\t\n").is_err());
        assert!(parse_reply("QUESTION:  ").is_err());
    }

    #[test]
    fn anything_else_is_a_plan() {
        assert_eq!(parse_reply("hello"), Ok(Reply::Plan("hello".to_string())));
    }

    // check_plan

    #[test]
    fn a_complete_code_plan_passes() {
        assert_eq!(check_plan(Flow::Code, CODE), Vec::<String>::new());
        assert_eq!(check_plan(Flow::Docs, DOCS), Vec::<String>::new());
        assert_eq!(check_plan(Flow::Tests, TESTS), Vec::<String>::new());
    }

    #[test]
    fn an_empty_plan_fails() {
        for flow in [Flow::Code, Flow::Docs, Flow::Tests] {
            assert!(!check_plan(flow, "").is_empty());
        }
    }

    #[test]
    fn a_missing_heading_is_named() {
        let plan = replace(CODE, "## Strings\nNone\n\n", "");
        let problems = check_plan(Flow::Code, &plan);
        assert_eq!(problems, vec!["## Strings is missing"]);
    }

    #[test]
    fn headings_out_of_order_fail() {
        let plan = replace(CODE, "## Where", "## Tmp");
        let plan = replace(&plan, "## Tests", "## Where");
        let plan = replace(&plan, "## Tmp", "## Tests");
        let problems = check_plan(Flow::Code, &plan);
        assert!(has(&problems, "out of order"));
    }

    #[test]
    fn a_duplicate_heading_fails() {
        let plan = format!("{CODE}\n## Where\nagain\n");
        assert!(has(&check_plan(Flow::Code, &plan), "## Where appears more than once"));
    }

    #[test]
    fn an_extra_heading_fails_and_is_cut_short() {
        let long = "x".repeat(500);
        let plan = replace(CODE, "## Tests", &format!("## {long}\nhi\n\n## Tests"));
        let problems = check_plan(Flow::Code, &plan);
        assert!(has(&problems, "unexpected heading"));
        assert!(problems.iter().all(|p| p.len() < 80));
    }

    #[test]
    fn a_heading_inside_a_code_fence_does_not_count() {
        let plan = replace(CODE, "## Strings\nNone\n\n", "```\n## Strings\n```\n\n");
        assert!(has(&check_plan(Flow::Code, &plan), "## Strings is missing"));
        // and a fenced extra heading is no extra heading
        let plan = replace(CODE, "None\n\n## Tests", "None\n```\n## Extra\n```\n\n## Tests");
        assert_eq!(check_plan(Flow::Code, &plan), Vec::<String>::new());
    }

    #[test]
    fn an_unclosed_fence_fails() {
        let plan = format!("{CODE}\n```\ntext\n");
        assert!(has(&check_plan(Flow::Code, &plan), "never closed"));
    }

    #[test]
    fn slice_dependencies_may_say_none() {
        assert!(check_plan(Flow::Code, CODE).is_empty());
        let plan = replace(CODE, "None\n\n## Tests", "none.\n\n## Tests");
        assert!(check_plan(Flow::Code, &plan).is_empty());
    }

    #[test]
    fn a_dependency_line_must_name_a_table() {
        let plan = replace(CODE, "None\n\n## Tests", "- street uses city::store\n\n## Tests");
        assert!(has(&check_plan(Flow::Code, &plan), "## Slice dependencies"));
        let plan = replace(CODE, "None\n\n## Tests", "- street uses city::store (ALLOWED): why\n\n## Tests");
        assert!(check_plan(Flow::Code, &plan).is_empty());
        let plan = replace(CODE, "None\n\n## Tests", "Some prose only.\n\n## Tests");
        assert!(has(&check_plan(Flow::Code, &plan), "## Slice dependencies"));
    }

    #[test]
    fn tests_must_list_at_least_one_test() {
        let plan = replace(CODE, "- model: a.rs, a_test", "No tests, sorry.");
        assert_eq!(check_plan(Flow::Code, &plan), vec!["## Tests must list at least one test"]);
        let plan = replace(CODE, "- model: a.rs, a_test", "1. model: a.rs");
        assert!(check_plan(Flow::Code, &plan).is_empty());
    }

    #[test]
    fn the_release_must_say_its_level() {
        let plan = replace(CODE, "patch, a fix", "big");
        assert!(has(&check_plan(Flow::Code, &plan), "## Release"));
        let plan = replace(TESTS, "## Release\npatch", "## Release\nminor");
        assert!(has(&check_plan(Flow::Tests, &plan), "## Release"));
    }

    #[test]
    fn a_docs_plan_needs_both_language_paths() {
        let plan = replace(DOCS, " and website/i18n/fr-CA/docusaurus-plugin-content-docs/current/a.md", "");
        assert!(has(&check_plan(Flow::Docs, &plan), "## Where"));
        let plan = replace(DOCS, "website/docs/a.md and ", "");
        assert!(has(&check_plan(Flow::Docs, &plan), "## Where"));
    }

    #[test]
    fn each_docs_fact_names_a_file() {
        let plan = replace(DOCS, "- It is so: src/a.rs", "- It is so: src/a.rs\n- It is also so");
        assert_eq!(check_plan(Flow::Docs, &plan), vec!["## Facts has a fact that names no file"]);
    }

    #[test]
    fn a_tests_plan_needs_a_faults_section_with_content() {
        let plan = replace(TESTS, "```json\n{ \"rust\": [] }\n```\n", "");
        assert!(has(&check_plan(Flow::Tests, &plan), "## Faults"));
        let plan = replace(TESTS, "```json", "```text");
        assert!(has(&check_plan(Flow::Tests, &plan), "## Faults"));
    }

    #[test]
    fn a_truncated_plan_ending_mid_heading_fails() {
        let plan = replace(CODE, "## Out of scope\nNothing\n", "## Out of sc");
        assert!(!check_plan(Flow::Code, &plan).is_empty());
        let plan = replace(CODE, "## Out of scope\nNothing\n", "##");
        assert!(has(&check_plan(Flow::Code, &plan), "## Out of scope is missing"));
    }

    // has_browser_test

    #[test]
    fn a_browser_test_in_tests_is_found() {
        for word in ["browser", "Playwright", "tests/e2e/a.spec.ts"] {
            let plan = replace(CODE, "- model: a.rs, a_test", &format!("- model: a\n- {word} (ui)"));
            assert!(has_browser_test(&plan), "{word}");
        }
        let plan = replace(CODE, "- model: a.rs, a_test", "- model: a\n  wrapped in a BROWSER");
        assert!(has_browser_test(&plan));
    }

    #[test]
    fn browser_words_in_another_section_do_not_count() {
        let plan = replace(CODE, "One thing.", "A browser Playwright tests/e2e/ change.");
        assert!(!has_browser_test(&plan));
        assert!(!has_browser_test(CODE));
    }
}
