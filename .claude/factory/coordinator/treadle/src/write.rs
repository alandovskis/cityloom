//! Treadle's write path to Linear: comments, states and labels.

#![allow(dead_code)] // Used from Task 7.

use serde_json::{Value, json};

use crate::linear::LinearClient;
use crate::source::SourceError;

/// Writes to an issue, found by its full identifier (`CLM-95`).
pub trait IssueWriter {
    fn post_comment(&self, identifier: &str, body: &str) -> Result<(), SourceError>;
    /// Moves the issue to the state of that name in its team.
    fn set_state(&self, identifier: &str, state: &str) -> Result<(), SourceError>;
    /// Adds the label of that name, keeping the issue's other labels.
    fn add_label(&self, identifier: &str, label: &str) -> Result<(), SourceError>;
    /// Removes the label of that name; an absent label is not an error.
    fn remove_label(&self, identifier: &str, label: &str) -> Result<(), SourceError>;
}

const LOOKUP: &str = "query($id: String!) { issue(id: $id) { id labels(first: 250) { nodes { id name } } \
    team { states(first: 250) { nodes { id name } } labels(first: 250) { nodes { id name } } } } \
    issueLabels(first: 250) { nodes { id name } } }";

const COMMENT: &str = "mutation($issueId: String!, $body: String!) { commentCreate(input: { issueId: $issueId, body: $body }) { success } }";
const STATE: &str = "mutation($id: String!, $stateId: String!) { issueUpdate(id: $id, input: { stateId: $stateId }) { success } }";
const LABELS: &str = "mutation($id: String!, $labelIds: [String!]!) { issueUpdate(id: $id, input: { labelIds: $labelIds }) { success } }";

fn missing(what: &str) -> SourceError {
    SourceError::Malformed(format!("no {what} in the answer"))
}

/// The `id`s of a `{ nodes: [{id, name}] }` list, by exact name.
fn named<'a>(data: &'a Value, pointer: &str) -> impl Iterator<Item = (&'a str, &'a str)> {
    data.pointer(pointer).and_then(Value::as_array).into_iter().flatten().filter_map(|n| Some((n.get("id")?.as_str()?, n.get("name")?.as_str()?)))
}

fn ids_of(data: &Value, pointer: &str) -> Vec<String> {
    named(data, pointer).map(|(id, _)| id.to_string()).collect()
}

impl LinearClient {
    /// The issue, its team's states and labels, and the workspace's labels.
    fn lookup(&self, identifier: &str) -> Result<Value, SourceError> {
        let data = self.query(LOOKUP, json!({ "id": identifier }))?;
        if data.pointer("/issue/id").and_then(Value::as_str).is_none() {
            return Err(SourceError::Malformed(format!("no issue {identifier}")));
        }
        Ok(data)
    }

    fn issue_id(data: &Value) -> Result<&str, SourceError> {
        data.pointer("/issue/id").and_then(Value::as_str).ok_or_else(|| missing("issue id"))
    }

    fn update(&self, query: &str, variables: Value) -> Result<(), SourceError> {
        let data = self.query(query, variables)?;
        let ok = data.pointer("/issueUpdate/success").or_else(|| data.pointer("/commentCreate/success")).and_then(Value::as_bool);
        if ok == Some(true) { Ok(()) } else { Err(SourceError::Malformed("Linear did not accept the write".to_string())) }
    }

    /// The id of the label of that name, the team's first, then the workspace's.
    fn label_id(data: &Value, label: &str) -> Result<String, SourceError> {
        named(data, "/issue/team/labels/nodes")
            .chain(named(data, "/issueLabels/nodes"))
            .find(|(_, name)| *name == label)
            .map(|(id, _)| id.to_string())
            .ok_or_else(|| SourceError::Malformed(format!("no label named {label:?}")))
    }
}

impl IssueWriter for LinearClient {
    fn post_comment(&self, identifier: &str, body: &str) -> Result<(), SourceError> {
        let data = self.lookup(identifier)?;
        self.update(COMMENT, json!({ "issueId": LinearClient::issue_id(&data)?, "body": body }))
    }

    fn set_state(&self, identifier: &str, state: &str) -> Result<(), SourceError> {
        let data = self.lookup(identifier)?;
        let state_id = named(&data, "/issue/team/states/nodes")
            .find(|(_, name)| *name == state)
            .map(|(id, _)| id)
            .ok_or_else(|| SourceError::Malformed(format!("no state named {state:?}")))?;
        self.update(STATE, json!({ "id": LinearClient::issue_id(&data)?, "stateId": state_id }))
    }

    fn add_label(&self, identifier: &str, label: &str) -> Result<(), SourceError> {
        let data = self.lookup(identifier)?;
        let label_id = LinearClient::label_id(&data, label)?;
        let mut ids = ids_of(&data, "/issue/labels/nodes");
        if ids.contains(&label_id) {
            return Ok(());
        }
        ids.push(label_id);
        self.update(LABELS, json!({ "id": LinearClient::issue_id(&data)?, "labelIds": ids }))
    }

    fn remove_label(&self, identifier: &str, label: &str) -> Result<(), SourceError> {
        let data = self.lookup(identifier)?;
        let held: Vec<(&str, &str)> = named(&data, "/issue/labels/nodes").collect();
        if !held.iter().any(|(_, name)| *name == label) {
            return Ok(());
        }
        let ids: Vec<&str> = held.iter().filter(|(_, name)| *name != label).map(|(id, _)| *id).collect();
        self.update(LABELS, json!({ "id": LinearClient::issue_id(&data)?, "labelIds": ids }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::source::SecretString;
    use std::io::{BufRead, BufReader, Read, Write};
    use std::net::TcpListener;
    use std::sync::{Arc, Mutex};

    /// A local server: `handler(authorization, request json)` gives (status, body).
    fn serve(handler: impl Fn(&str, &Value) -> (u16, String) + Send + 'static) -> String {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/graphql", listener.local_addr().unwrap());
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(mut stream) = stream else { continue };
                let mut reader = BufReader::new(stream.try_clone().unwrap());
                let (mut length, mut auth) = (0usize, String::new());
                loop {
                    let mut line = String::new();
                    if reader.read_line(&mut line).unwrap_or(0) == 0 || line.trim().is_empty() {
                        break;
                    }
                    let lower = line.to_ascii_lowercase();
                    if let Some(v) = lower.strip_prefix("content-length:") {
                        length = v.trim().parse().unwrap();
                    }
                    if lower.starts_with("authorization:") {
                        auth = line["authorization:".len()..].trim().to_string();
                    }
                }
                let mut body = vec![0; length];
                reader.read_exact(&mut body).unwrap();
                let request: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
                let (status, answer) = handler(&auth, &request);
                let _ = write!(
                    stream,
                    "HTTP/1.1 {status} X\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{answer}",
                    answer.len()
                );
            }
        });
        url
    }

    fn client(url: String) -> LinearClient {
        LinearClient::new(url, SecretString::new("lin_api_SECRET".into()))
    }

    const FEASIBLE: &str = "S-feasible · faisable";
    const REVIEW: &str = "S-review · révision";

    /// The lookup answer: the issue holds `held` label ids.
    fn lookup(held: Value) -> String {
        let nodes = |v: Value| json!({ "nodes": v });
        json!({"data": {
            "issue": {"id": "uuid-95", "labels": nodes(held),
                "team": {"states": nodes(json!([{"id": "st-todo", "name": "Todo"}, {"id": "st-prog", "name": "In Progress"}])),
                         "labels": nodes(json!([{"id": "l-feasible", "name": FEASIBLE}, {"id": "l-other", "name": "other"}]))}},
            "issueLabels": nodes(json!([{"id": "l-review", "name": REVIEW}]))
        }})
        .to_string()
    }

    fn ok(mutation: &str) -> String {
        json!({"data": {mutation: {"success": true}}}).to_string()
    }

    type Writes = Arc<Mutex<Vec<(String, Value)>>>;

    /// A server that answers the lookup with `held` and records the mutations.
    fn recording(held: Value) -> (String, Writes) {
        let seen = Arc::new(Mutex::new(Vec::new()));
        let log = seen.clone();
        let url = serve(move |auth, req| {
            assert_eq!(auth, "lin_api_SECRET");
            let query = req["query"].as_str().unwrap().to_string();
            if query.starts_with("mutation") {
                let name = if query.contains("commentCreate") { "commentCreate" } else { "issueUpdate" };
                log.lock().unwrap().push((query, req["variables"].clone()));
                return (200, ok(name));
            }
            assert_eq!(req["variables"]["id"], "CLM-95", "the issue is found by its identifier");
            (200, lookup(held.clone()))
        });
        (url, seen)
    }

    #[test]
    fn a_comment_is_created_on_the_issue_found_by_identifier() {
        let (url, seen) = recording(json!([]));
        let body = "line \"one\"\n{ not: graphql }";
        client(url).post_comment("CLM-95", body).unwrap();
        let seen = seen.lock().unwrap();
        assert_eq!(seen.len(), 1, "one write after the lookup");
        assert!(seen[0].0.contains("commentCreate") && !seen[0].0.contains("not: graphql"), "the body is a variable, never in the query");
        assert_eq!(seen[0].1, json!({"issueId": "uuid-95", "body": body}));
    }

    #[test]
    fn a_state_is_set_by_name_in_the_issues_team() {
        let (url, seen) = recording(json!([]));
        client(url).set_state("CLM-95", "In Progress").unwrap();
        let seen = seen.lock().unwrap();
        assert_eq!(seen.len(), 1);
        assert!(seen[0].0.contains("issueUpdate") && seen[0].0.contains("stateId"));
        assert_eq!(seen[0].1, json!({"id": "uuid-95", "stateId": "st-prog"}));
    }

    #[test]
    fn adding_a_label_keeps_the_others() {
        let (url, seen) = recording(json!([{"id": "l-other", "name": "other"}]));
        let c = client(url);
        c.add_label("CLM-95", FEASIBLE).unwrap();
        c.add_label("CLM-95", REVIEW).unwrap();
        let seen = seen.lock().unwrap();
        assert_eq!(seen[0].1, json!({"id": "uuid-95", "labelIds": ["l-other", "l-feasible"]}), "a team label, with the others kept");
        assert_eq!(seen[1].1, json!({"id": "uuid-95", "labelIds": ["l-other", "l-review"]}), "a workspace label");
        assert!(seen[0].0.contains("labelIds"));
    }

    #[test]
    fn removing_a_label_keeps_the_others_and_an_absent_one_is_not_an_error() {
        let (url, seen) = recording(json!([{"id": "l-other", "name": "other"}, {"id": "l-feasible", "name": FEASIBLE}]));
        let c = client(url);
        c.remove_label("CLM-95", FEASIBLE).unwrap();
        c.remove_label("CLM-95", REVIEW).unwrap();
        let seen = seen.lock().unwrap();
        assert_eq!(seen.len(), 1, "removing an absent label sends no update");
        assert_eq!(seen[0].1, json!({"id": "uuid-95", "labelIds": ["l-other"]}));
    }

    #[test]
    fn removing_an_absent_label_is_not_an_error() {
        let (url, seen) = recording(json!([]));
        client(url).remove_label("CLM-95", FEASIBLE).unwrap();
        assert!(seen.lock().unwrap().is_empty());
    }

    #[test]
    fn an_unknown_state_or_label_name_is_an_error_naming_it() {
        let (url, seen) = recording(json!([]));
        let c = client(url);
        let state = c.set_state("CLM-95", "Nowhere").unwrap_err();
        assert!(matches!(&state, SourceError::Malformed(m) if m.contains("Nowhere")), "{state:?}");
        let label = c.add_label("CLM-95", "S-feasible - faisable").unwrap_err();
        assert!(matches!(&label, SourceError::Malformed(m) if m.contains("S-feasible - faisable")), "{label:?}");
        assert!(seen.lock().unwrap().is_empty(), "nothing is written");
    }

    #[test]
    fn the_token_never_appears_in_an_error_or_debug_output() {
        let url = serve(|_, _| (401, r#"{"errors":[{"message":"Authentication required"}]}"#.to_string()));
        let c = client(url);
        for error in [c.post_comment("CLM-95", "b").unwrap_err(), c.set_state("CLM-95", "Todo").unwrap_err(), c.add_label("CLM-95", FEASIBLE).unwrap_err()] {
            assert_eq!(error, SourceError::Status(401));
            assert!(!error.to_string().contains("lin_api_SECRET"));
            assert!(!format!("{error:?}").contains("lin_api_SECRET"));
        }
        assert!(!format!("{c:?}").contains("lin_api_SECRET"));
    }
}
