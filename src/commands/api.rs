//! `bfr api --query <GRAPHQL> [--variables JSON]`: one GraphQL operation
//! with the key, to Buffer's endpoint only. A mutation asks first unless
//! --force.

use pk_cli_core::{confirm, output, CliError};
use serde_json::Value;

use super::Ctx;
use crate::cli::ApiCmd;
use crate::client::{self, Retry};

/// Whether a GraphQL document holds a mutation: its first operation keyword,
/// comments and strings aside.
pub fn is_mutation(doc: &str) -> bool {
    let mut cleaned = String::new();
    let mut in_string = false;
    let mut chars = doc.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '"' => in_string = !in_string,
            '\\' if in_string => {
                chars.next();
            }
            '#' if !in_string => {
                for n in chars.by_ref() {
                    if n == '\n' {
                        break;
                    }
                }
                cleaned.push(' ');
            }
            _ if !in_string => cleaned.push(c),
            _ => {}
        }
    }
    cleaned
        .split(|c: char| !c.is_alphanumeric() && c != '_')
        .any(|w| w == "mutation")
}

pub fn run(ctx: &Ctx, a: &ApiCmd) -> Result<(), CliError> {
    let doc = match (&a.query, &a.query_file) {
        (Some(q), _) => q.clone(),
        (None, Some(p)) => std::fs::read_to_string(p)
            .map_err(|e| CliError::Usage(format!("cannot read {}: {e}", p.display())))?,
        (None, None) => return Err(CliError::Usage("give --query or --query-file".into())),
    };
    if doc.trim().is_empty() {
        return Err(CliError::Usage("the GraphQL document is empty".into()));
    }
    let variables: Value = match &a.variables {
        Some(v) => serde_json::from_str(v)
            .ok()
            .filter(Value::is_object)
            .ok_or_else(|| CliError::Usage("--variables is not a JSON object".into()))?,
        None => Value::Object(Default::default()),
    };
    let mutation = is_mutation(&doc);
    if mutation {
        confirm::gate(&ctx.common, a.force, "Send this mutation to Buffer?")?;
    }
    let transport = ctx.transport()?;
    let c = ctx.client(&transport)?;
    let retry = if mutation {
        Retry::Mutation
    } else {
        Retry::Query
    };
    let resp = c.send_raw(&doc, &variables, retry)?;
    let parsed = serde_json::from_str::<Value>(&resp.body);
    let failed = resp.status != 200
        || parsed
            .as_ref()
            .map(|v| v["errors"].as_array().is_some_and(|e| !e.is_empty()) && v["data"].is_null())
            .unwrap_or(true);
    // Buffer's own body, errors included, as `gh api` does; under --json a
    // failure is the one error document instead.
    if !failed || !ctx.json() {
        match parsed {
            Ok(v) => output::json(&v),
            Err(_) if resp.body.is_empty() => {}
            Err(_) => println!("{}", resp.body),
        }
    }
    if failed {
        Err(client::api_error(&resp))
    } else {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mutations_are_recognised() {
        assert!(is_mutation("mutation CreatePost { x }"));
        assert!(is_mutation("  # a note\nmutation { deletePost }"));
        assert!(!is_mutation("query { account { id } }"));
        assert!(!is_mutation(
            "{ posts(input: {text: \"mutation\"}) { id } }"
        ));
        assert!(!is_mutation("# mutation\nquery Q { account { id } }"));
    }
}
