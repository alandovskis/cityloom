//! Turns Claude's `--output-format stream-json` output into one outcome. Pure:
//! it reads text and decides; running the process is the runner's job.
//!
//! Field names come from captured streams (tests/fixtures/claude-*.jsonl): the
//! `result` event carries `is_error`, `result`, `structured_output`,
//! `permission_denials[].tool_name`, `usage`, `modelUsage`, and `api_error`;
//! the `rate_limit_event` carries `rate_limit_info.unifiedWindows.*.utilization`.

use crate::provider::Outcome;
use serde_json::Value;

/// Token counts reported by the result event.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Usage {
    pub input_tokens: u64,
    pub output_tokens: u64,
}

/// What one Claude run reported.
#[derive(Debug, Clone, PartialEq)]
pub struct StreamResult {
    pub result: Option<serde_json::Value>,
    pub is_error: bool,
    pub permission_denials: Vec<String>,
    pub rate_limit_utilization: Option<f64>,
    pub model: Option<String>,
    pub usage: Option<Usage>,
}

/// The longest reason text kept.
const REASON_MAX_CHARS: usize = 200;

/// Parses the stream: one JSON object per line, unparseable lines skipped.
/// The last `result` event decides; without one this is an error.
pub fn parse_stream(output: &str) -> Result<StreamResult, String> {
    let mut result_event: Option<Value> = None;
    let mut init_model: Option<String> = None;
    let mut utilization: Option<f64> = None;

    for event in output.lines().filter_map(|line| serde_json::from_str::<Value>(line).ok()) {
        match event.get("type").and_then(Value::as_str) {
            Some("result") => result_event = Some(event),
            Some("system") if event.get("subtype").and_then(Value::as_str) == Some("init") => {
                init_model = string_at(&event, "model");
            }
            Some("rate_limit_event") => {
                if let Some(u) = max_utilization(&event) {
                    utilization = Some(u);
                }
            }
            _ => {}
        }
    }

    let event = result_event.ok_or_else(|| "no result event".to_string())?;
    let result =
        event.get("structured_output").cloned().or_else(|| event.get("result").and_then(Value::as_str).and_then(|text| serde_json::from_str(text).ok()));
    let permission_denials = event
        .get("permission_denials")
        .and_then(Value::as_array)
        .map(|all| all.iter().map(|d| string_at(d, "tool_name").unwrap_or_else(|| "unknown".to_string())).collect())
        .unwrap_or_default();
    let model = event.get("modelUsage").and_then(Value::as_object).and_then(|m| m.keys().next().cloned()).or(init_model);
    let usage =
        event.get("usage").and_then(|u| Some(Usage { input_tokens: u.get("input_tokens")?.as_u64()?, output_tokens: u.get("output_tokens")?.as_u64()? }));

    Ok(StreamResult {
        result,
        is_error: event.get("is_error").and_then(Value::as_bool).unwrap_or(false),
        permission_denials,
        rate_limit_utilization: utilization,
        model,
        usage,
    })
}

fn string_at(v: &Value, key: &str) -> Option<String> {
    v.get(key).and_then(Value::as_str).map(str::to_string)
}

/// The highest utilization among the windows of a rate-limit event: the one
/// closest to its limit is the binding one.
fn max_utilization(event: &Value) -> Option<f64> {
    event.get("rate_limit_info")?.get("unifiedWindows")?.as_object()?.values().filter_map(|w| w.get("utilization")?.as_f64()).reduce(f64::max)
}

/// Decides how a run ended. Only shapes seen in captured streams are
/// recognised: a signed-out run is a result event with `is_error` and
/// `api_error` "no_credential" (captures/claude-signed-out-*.json). No usage
/// or rate-limit error has been captured, so `LimitReached` is never returned
/// and text that merely mentions a limit is a plain `Failed`.
pub fn classify(exit_code: i32, output: &str) -> Outcome {
    let parsed = match parse_stream(output) {
        Ok(p) => p,
        Err(e) => {
            return failed(format!("{e} (exit {exit_code}): {}", first_line(output)));
        }
    };
    if parsed.is_error && result_event_api_error(output).as_deref() == Some("no_credential") {
        return Outcome::LoginError;
    }
    if parsed.is_error {
        return failed(format!("Claude reported an error (exit {exit_code}): {}", result_event_text(output)));
    }
    if exit_code != 0 {
        return failed(format!("Claude exited with code {exit_code}"));
    }
    Outcome::Succeeded
}

fn last_result_event(output: &str) -> Option<Value> {
    output.lines().filter_map(|l| serde_json::from_str::<Value>(l).ok()).rfind(|e| e.get("type").and_then(Value::as_str) == Some("result"))
}

fn result_event_api_error(output: &str) -> Option<String> {
    string_at(&last_result_event(output)?, "api_error")
}

fn result_event_text(output: &str) -> String {
    last_result_event(output).and_then(|e| string_at(&e, "result")).unwrap_or_default()
}

fn first_line(output: &str) -> &str {
    output.lines().find(|l| !l.trim().is_empty()).unwrap_or("")
}

fn failed(reason: String) -> Outcome {
    Outcome::Failed { reason: sanitise(&reason) }
}

/// Redacts anything that looks like a bearer token or an `sk-` key, then
/// trims to the reason limit.
fn sanitise(text: &str) -> String {
    let mut out: Vec<&str> = Vec::new();
    let mut after_bearer = false;
    for word in text.split_whitespace() {
        let core = word.trim_start_matches(|c: char| !c.is_alphanumeric());
        if after_bearer || core.starts_with("sk-") {
            out.push("[redacted]");
            after_bearer = false;
        } else {
            after_bearer = core.eq_ignore_ascii_case("bearer");
            out.push(word);
        }
    }
    out.join(" ").chars().take(REASON_MAX_CHARS).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    const STRUCTURED: &str = include_str!("../tests/fixtures/claude-structured.jsonl");
    const DENIED: &str = include_str!("../tests/fixtures/claude-denied-write.jsonl");
    const SIGNED_OUT: &str = include_str!("../tests/fixtures/claude-signed-out.jsonl");

    fn failed_reason(o: Outcome) -> String {
        match o {
            Outcome::Failed { reason } => reason,
            other => panic!("expected Failed, got {other:?}"),
        }
    }

    #[test]
    fn a_normal_result_is_succeeded_with_the_structured_output() {
        let r = parse_stream(STRUCTURED).unwrap();
        assert_eq!(r.result, Some(serde_json::json!({"word": "ready"})));
        assert!(!r.is_error);
        assert_eq!(r.model.as_deref(), Some("claude-opus-5-5"));
        assert_eq!(r.usage, Some(Usage { input_tokens: 2, output_tokens: 52 }));
        assert_eq!(classify(0, STRUCTURED), Outcome::Succeeded);
    }

    #[test]
    fn the_result_text_is_parsed_as_json_without_structured_output() {
        let out = r#"{"type":"result","is_error":false,"result":"{\"a\":1}"}"#;
        assert_eq!(parse_stream(out).unwrap().result, Some(serde_json::json!({"a": 1})));
        let plain = r#"{"type":"result","is_error":false,"result":"just words"}"#;
        assert_eq!(parse_stream(plain).unwrap().result, None);
    }

    #[test]
    fn a_denied_write_that_exits_zero_is_reported_in_permission_denials() {
        let r = parse_stream(DENIED).unwrap();
        assert_eq!(r.permission_denials, vec!["Write".to_string()]);
        assert!(!r.is_error);
        assert_eq!(r.model.as_deref(), Some("claude-sonnet-5-5"));
    }

    #[test]
    fn a_missing_result_event_is_failed_not_succeeded() {
        let no_result = r#"{"type":"system","subtype":"init"}"#;
        assert_eq!(parse_stream(no_result), Err("no result event".to_string()));
        assert!(failed_reason(classify(0, no_result)).contains("no result event"));
    }

    #[test]
    fn a_nonzero_exit_with_a_result_is_failed() {
        assert!(failed_reason(classify(2, STRUCTURED)).contains("exit"));
    }

    #[test]
    fn an_is_error_result_is_failed() {
        let out = r#"{"type":"result","is_error":true,"result":"boom"}"#;
        assert!(failed_reason(classify(0, out)).contains("boom"));
    }

    #[test]
    fn garbage_lines_are_skipped() {
        let out = format!("not json\n\n{{broken\n{STRUCTURED}\n[1,2]\n");
        assert_eq!(classify(0, &out), Outcome::Succeeded);
    }

    #[test]
    fn a_captured_signed_out_stream_is_a_login_error() {
        assert_eq!(classify(1, SIGNED_OUT), Outcome::LoginError);
    }

    #[test]
    fn a_login_error_and_a_limit_are_never_guessed_from_free_text() {
        // No limit shape has been captured, so none is recognised.
        for text in ["You have hit your usage limit", "rate limit reached, resets at 5pm", "Not logged in"] {
            let out = format!(r#"{{"type":"result","is_error":true,"result":"{text}"}}"#);
            assert!(matches!(classify(1, &out), Outcome::Failed { .. }), "{text}");
            assert!(matches!(classify(1, text), Outcome::Failed { .. }), "{text}");
        }
    }

    #[test]
    fn the_reason_is_trimmed_and_carries_no_bearer_token() {
        let long = "x".repeat(500);
        let out = format!(r#"{{"type":"result","is_error":true,"result":"Bearer abc.DEF-123 sk-ant-oat01-SECRETVALUE {long}"}}"#);
        let reason = failed_reason(classify(1, &out));
        assert!(reason.chars().count() <= 200);
        assert!(!reason.contains("abc.DEF-123"));
        assert!(!reason.contains("SECRETVALUE"));
        assert!(!reason.contains("sk-ant"));
        let raw = failed_reason(classify(1, "Authorization: Bearer tok123456 sk-abcdef123456"));
        assert!(!raw.contains("tok123456") && !raw.contains("abcdef123456"));
    }

    #[test]
    fn the_rate_limit_event_utilization_is_read() {
        // five_hour 0.21, seven_day 0.49: the higher one is the binding window.
        let r = parse_stream(STRUCTURED).unwrap();
        assert_eq!(r.rate_limit_utilization, Some(0.49));
        let none = parse_stream(r#"{"type":"result","is_error":false}"#).unwrap();
        assert_eq!(none.rate_limit_utilization, None);
    }
}
