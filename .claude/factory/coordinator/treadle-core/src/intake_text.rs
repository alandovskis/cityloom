//! The texts of the records the intake posts, laid out as the skills post them.

use crate::triage::{Flow, TriageResult};

/// The feasible record: `Flow:` is its second non-blank line and `From:` its
/// third, as the triage skill's **Reading `From:`** demands. A newline or CR
/// in `from_state` becomes a space, so a state name never adds a line.
pub fn triage_feasible(flow: Flow, from_state: &str, r: &TriageResult) -> String {
    let flow = match flow {
        Flow::Code => "code",
        Flow::Docs => "docs",
        Flow::Tests => "tests",
    };
    let from: String = from_state.chars().map(|c| if matches!(c, '\n' | '\r') { ' ' } else { c }).collect();
    format!(
        "**Factory \u{b7} triage: feasible**\nFlow: {flow}\nFrom: {from}\n\n## How to build\n{}\n\n## How to test\n{}\n\n## How to exercise\n{}\n",
        r.how_to_build.trim(),
        r.how_to_test.trim(),
        r.how_to_exercise.trim()
    )
}

/// A station's hand-back: the header, then the question or reason.
pub fn handed_back(station: &str, text: &str) -> String {
    format!("**Factory \u{b7} handed back** ({station})\n\n{}\n", text.trim())
}

/// The plan's record: the header, then the plan as the model wrote it.
pub fn plan(plan: &str) -> String {
    format!("**Factory \u{b7} plan**\n\n{}\n", plan.trim())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::record::{Comment, Flow as RFlow, RecordKind, parse_record};

    fn result(flow: Flow) -> TriageResult {
        TriageResult {
            verdict: crate::triage::Verdict::Feasible,
            flow,
            how_to_build: "build it".into(),
            how_to_test: "test it".into(),
            how_to_exercise: "exercise it".into(),
            question: None,
        }
    }

    fn kind(body: &str) -> Option<RecordKind> {
        parse_record(&Comment { id: "c".into(), author: "a".into(), created_at: 1, body: body.into() }).map(|r| r.kind)
    }

    #[test]
    fn the_feasible_record_has_flow_second_and_from_third_non_blank_line() {
        let t = triage_feasible(Flow::Docs, "Todo", &result(Flow::Docs));
        let lines: Vec<&str> = t.lines().filter(|l| !l.trim().is_empty()).collect();
        assert_eq!(lines[0], "**Factory \u{b7} triage: feasible**");
        assert_eq!(lines[1], "Flow: docs");
        assert_eq!(lines[2], "From: Todo");
        assert_eq!(
            t,
            "**Factory \u{b7} triage: feasible**\nFlow: docs\nFrom: Todo\n\n## How to build\nbuild it\n\n## How to test\ntest it\n\n## How to exercise\nexercise it\n"
        );
    }

    #[test]
    fn parse_record_reads_the_flow_back() {
        for (flow, want) in [(Flow::Code, RFlow::Code), (Flow::Docs, RFlow::Docs), (Flow::Tests, RFlow::Tests)] {
            let t = triage_feasible(flow, "Todo", &result(flow));
            assert_eq!(kind(&t), Some(RecordKind::TriageFeasible { flow: want }));
        }
    }

    #[test]
    fn parse_record_reads_a_handed_back_station() {
        assert_eq!(kind(&handed_back("triage", "Which one?")), Some(RecordKind::HandedBack { station: "triage".into() }));
        assert_eq!(handed_back("plan", "  why \n"), "**Factory \u{b7} handed back** (plan)\n\nwhy\n");
    }

    #[test]
    fn parse_record_reads_the_plan_header() {
        assert_eq!(kind(&plan("# Plan\n")), Some(RecordKind::Plan));
        assert_eq!(plan("\n  # Plan\n\n"), "**Factory \u{b7} plan**\n\n# Plan\n");
    }

    #[test]
    fn a_from_state_with_a_newline_is_rejected_by_the_caller_contract() {
        let t = triage_feasible(Flow::Code, "To\ndo\r\nnow\rx", &result(Flow::Code));
        let lines: Vec<&str> = t.lines().filter(|l| !l.trim().is_empty()).collect();
        assert_eq!(lines[2], "From: To do  now x");
        assert!(!t.contains('\r'));
        assert_eq!(lines[3], "## How to build");
    }

    #[test]
    fn the_texts_contain_the_models_text_verbatim_after_the_header() {
        let body = "intro\n**Factory \u{b7} plan**\nmore";
        let t = plan(body);
        assert_eq!(t, format!("**Factory \u{b7} plan**\n\n{body}\n"));
        assert_eq!(kind(&t), Some(RecordKind::Plan));
        assert_eq!(t.lines().filter(|l| l.starts_with("**Factory")).count(), 2);
        let h = handed_back("plan", "**Factory \u{b7} plan**");
        assert_eq!(kind(&h), Some(RecordKind::HandedBack { station: "plan".into() }));
        assert!(h.ends_with("\n\n**Factory \u{b7} plan**\n"));
    }
}
