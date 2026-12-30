//! How the model finds the tools that only scripts can call. The request
//! does not declare them, so the `codemode` description says which there
//! are ([`section`]), and a script looks them up ([`describe`], [`search`]).
//!
//! The tools of a namespace, such as an MCP server, are named `NAME__…`.
//! Only the namespace is listed, so a server with hundreds of tools costs
//! one line. Other tools are listed by name.
//!
//! The ranking is adapted from Pi (`third_party/pi`).

use std::collections::{HashMap, HashSet};

use serde_json::{Map, Value, json};

use crate::contracts::{Definition, Namespace};

/// Characters of one namespace's or tool's summary in [`section`], at most.
const LINE_CHARS: usize = 250;
/// Characters of all those summaries of one list together. They shrink to
/// fit. Names are always listed.
const LIST_CHARS: usize = 4096;
/// A namespace whose tools take more characters than this with their
/// summaries is described by their names alone.
const NAMESPACE_CHARS: usize = 6000;
/// Characters of a tool's summary inside a namespace.
const SUMMARY_CHARS: usize = 100;
/// Characters of a description in a search result.
const MATCH_CHARS: usize = 600;
/// Characters of a server's instructions that a script is given.
const INSTRUCTIONS_CHARS: usize = 4000;
/// Search results that carry their schema, so that the best matches need no
/// second look.
const MATCHES_WITH_SCHEMA: usize = 2;

const INTRO: &str = "Only scripts can call the tools below. \
`search(query, {namespace?, limit?})` finds tools: a list of `{name, description}`, the best two \
with their `schema`. `describe(name)` gives a tool's `{name, description, schema}`, or a \
namespace's `{name, description, instructions, tools}`. Get a tool's schema before its first call.";

/// What the `codemode` description adds for `tools`, those that only
/// scripts can call. `None` when there are none.
pub fn section(tools: &[Definition], namespaces: &[Namespace]) -> Option<String> {
    if tools.is_empty() {
        return None;
    }
    let mut groups: Vec<(&Namespace, usize)> = namespaces
        .iter()
        .map(|namespace| (namespace, members(tools, &namespace.name).count()))
        .filter(|(_, count)| *count > 0)
        .collect();
    groups.sort_by(|a, b| a.0.name.cmp(&b.0.name));
    let loose: Vec<&Definition> = tools
        .iter()
        .filter(|tool| namespace_of(tool, namespaces).is_none())
        .collect();

    let mut section = INTRO.to_string();
    if !groups.is_empty() {
        section.push_str("\nNamespaces (the tool `read` of `docs` is named `docs__read`):");
        let limit = LINE_CHARS.min(LIST_CHARS / groups.len());
        for (namespace, count) in groups {
            let plural = if count == 1 { "" } else { "s" };
            section.push_str(&format!("\n- {} ({count} tool{plural})", namespace.name));
            push_summary(&mut section, &namespace_summary(namespace), limit);
        }
    }
    if !loose.is_empty() {
        section.push_str("\nTools:");
        let limit = LINE_CHARS.min(LIST_CHARS / loose.len());
        for tool in loose {
            section.push_str("\n- ");
            section.push_str(&tool.name);
            push_summary(&mut section, first_line(&tool.description), limit);
        }
    }
    Some(section)
}

/// One tool or namespace of `tools`, as `describe(name)` returns it.
pub fn describe(tools: &[Definition], namespaces: &[Namespace], name: &str) -> Option<Value> {
    if let Some(tool) = tools.iter().find(|tool| tool.name == name) {
        return Some(json!({
            "name": tool.name,
            "description": tool.description,
            "schema": schema_of(tool),
        }));
    }
    let namespace = namespaces.iter().find(|namespace| namespace.name == name)?;
    let members: Vec<&Definition> = members(tools, name).collect();
    if members.is_empty() {
        return None;
    }
    let mut listed: Vec<Value> = members
        .iter()
        .map(|tool| {
            json!({
                "name": tool.name,
                "summary": cut(first_line(&tool.description), SUMMARY_CHARS),
            })
        })
        .collect();
    if Value::Array(listed.clone()).to_string().len() > NAMESPACE_CHARS {
        listed = members.iter().map(|tool| json!(tool.name)).collect();
    }
    let mut described = Map::new();
    described.insert("name".into(), json!(namespace.name));
    if let Some(description) = &namespace.description {
        described.insert("description".into(), json!(description));
    }
    if let Some(instructions) = &namespace.instructions {
        described.insert(
            "instructions".into(),
            json!(cut(instructions, INSTRUCTIONS_CHARS)),
        );
    }
    described.insert("tools".into(), Value::Array(listed));
    Some(Value::Object(described))
}

/// The tools of `tools` that match `query`, best first, as `search` returns
/// them. `namespace` narrows them.
pub fn search(
    tools: &[Definition],
    namespaces: &[Namespace],
    query: &str,
    namespace: Option<&str>,
    limit: usize,
) -> anyhow::Result<Value> {
    let candidates: Vec<&Definition> = match namespace {
        Some(name) => {
            if !namespaces.iter().any(|namespace| namespace.name == name)
                || members(tools, name).next().is_none()
            {
                anyhow::bail!("there is no namespace {name:?}");
            }
            members(tools, name).collect()
        }
        None => tools.iter().collect(),
    };
    let found = rank(&candidates, namespaces, query)
        .into_iter()
        .take(limit)
        .enumerate()
        .map(|(at, tool)| {
            let mut found = json!({
                "name": tool.name,
                "description": cut(tool.description.trim(), MATCH_CHARS),
            });
            if at < MATCHES_WITH_SCHEMA {
                found["schema"] = schema_of(tool);
            }
            found
        })
        .collect();
    Ok(Value::Array(found))
}

fn members<'a>(
    tools: &'a [Definition],
    namespace: &'a str,
) -> impl Iterator<Item = &'a Definition> {
    tools.iter().filter(move |tool| is_member(tool, namespace))
}

fn is_member(tool: &Definition, namespace: &str) -> bool {
    tool.name
        .strip_prefix(namespace)
        .is_some_and(|rest| rest.starts_with("__"))
}

fn namespace_of<'a>(tool: &Definition, namespaces: &'a [Namespace]) -> Option<&'a Namespace> {
    namespaces
        .iter()
        .find(|namespace| is_member(tool, &namespace.name))
}

fn schema_of(tool: &Definition) -> Value {
    serde_json::from_str(&tool.schema).unwrap_or_else(|_| Value::String(tool.schema.clone()))
}

/// What a namespace is for: the user's words, else the first line of the
/// server's instructions that is not a heading.
fn namespace_summary(namespace: &Namespace) -> String {
    if let Some(description) = &namespace.description {
        return description.split_whitespace().collect::<Vec<_>>().join(" ");
    }
    let instructions = namespace.instructions.as_deref().unwrap_or_default();
    let mut lines = instructions
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty());
    let first = lines.clone().next().unwrap_or_default();
    lines
        .find(|line| !line.starts_with('#'))
        .unwrap_or(first)
        .trim_start_matches('#')
        .trim()
        .to_string()
}

fn first_line(text: &str) -> &str {
    text.trim().lines().next().unwrap_or_default().trim()
}

/// `text` cut to `limit` characters.
fn cut(text: &str, limit: usize) -> String {
    if text.chars().count() <= limit {
        return text.to_string();
    }
    match limit {
        0 | 1 => String::new(),
        _ => {
            let head: String = text.chars().take(limit - 1).collect();
            format!("{}…", head.trim_end())
        }
    }
}

fn push_summary(section: &mut String, summary: &str, limit: usize) {
    let summary = cut(summary, limit);
    if !summary.is_empty() {
        section.push_str(": ");
        section.push_str(&summary);
    }
}

/// BM25 constants, and what a query word is worth in a name or in the
/// namespace's text, times its rarity. A match in a name beats any number
/// of mentions in a description.
const K1: f64 = 1.2;
const B: f64 = 0.75;
const NAME_WEIGHT: f64 = 3.0;
const NAMESPACE_WEIGHT: f64 = 0.5;

/// The words of a name or a text: split at punctuation and at capitals,
/// lowercase, without the commonest words and plural endings.
fn words(text: &str) -> Vec<String> {
    const COMMON: &[&str] = &[
        "a", "an", "and", "are", "as", "at", "be", "by", "for", "from", "in", "is", "it", "of",
        "on", "or", "that", "the", "this", "to", "with",
    ];
    let mut split = String::with_capacity(text.len());
    let mut lower_before = false;
    for c in text.chars() {
        if c.is_uppercase() && lower_before {
            split.push(' ');
        }
        lower_before = c.is_lowercase() || c.is_numeric();
        if c.is_alphanumeric() {
            split.extend(c.to_lowercase());
        } else {
            split.push(' ');
        }
    }
    split
        .split_whitespace()
        .filter(|word| !COMMON.contains(word))
        .map(singular)
        .collect()
}

fn singular(word: &str) -> String {
    let long = word.len() > 3;
    match word.strip_suffix("ies") {
        Some(stem) if word.len() > 4 => format!("{stem}y"),
        _ => match word.strip_suffix('s') {
            Some(stem) if long && !stem.ends_with('s') => stem.to_string(),
            _ => word.to_string(),
        },
    }
}

/// The descriptions and property names of a schema.
fn schema_text(schema: &Value, text: &mut String) {
    let push = |text: &mut String, part: &str| {
        text.push(' ');
        text.push_str(part);
    };
    if let Some(description) = schema.get("description").and_then(Value::as_str) {
        push(text, description);
    }
    if let Some(properties) = schema.get("properties").and_then(Value::as_object) {
        for (name, property) in properties {
            push(text, name);
            schema_text(property, text);
        }
    }
    if let Some(items) = schema.get("items") {
        schema_text(items, text);
    }
    for key in ["anyOf", "oneOf", "allOf"] {
        for variant in schema
            .get(key)
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
        {
            schema_text(variant, text);
        }
    }
}

struct Document<'a> {
    tool: &'a Definition,
    name: HashSet<String>,
    text: HashMap<String, usize>,
    length: usize,
    namespace: HashSet<String>,
}

/// The tools that match any word of `query`: a tool of exactly that name
/// first, then those that match more of the words, then by score.
fn rank<'a>(
    tools: &[&'a Definition],
    namespaces: &[Namespace],
    query: &str,
) -> Vec<&'a Definition> {
    let mut terms = words(query);
    terms.sort();
    terms.dedup();
    let documents: Vec<Document<'a>> = tools
        .iter()
        .map(|&tool| {
            let mut text = tool.description.clone();
            schema_text(&schema_of(tool), &mut text);
            let text = words(&text);
            let length = text.len();
            let mut counts = HashMap::new();
            for word in text {
                *counts.entry(word).or_insert(0) += 1;
            }
            let namespace = namespace_of(tool, namespaces)
                .map(|namespace| words(&namespace_summary(namespace)))
                .unwrap_or_default();
            Document {
                tool,
                name: words(&tool.name).into_iter().collect(),
                text: counts,
                length,
                namespace: namespace.into_iter().collect(),
            }
        })
        .collect();
    let average =
        documents.iter().map(|d| d.length).sum::<usize>() as f64 / documents.len().max(1) as f64;
    let rarity: Vec<f64> = terms
        .iter()
        .map(|term| {
            let with = documents
                .iter()
                .filter(|d| {
                    d.name.contains(term) || d.text.contains_key(term) || d.namespace.contains(term)
                })
                .count() as f64;
            (1.0 + (documents.len() as f64 - with + 0.5) / (with + 0.5)).ln()
        })
        .collect();
    let asked = query.trim().to_lowercase();
    let mut matches: Vec<(bool, usize, f64, &Definition)> = documents
        .iter()
        .filter_map(|document| {
            let norm = K1 * (1.0 - B + B * document.length as f64 / average.max(1.0));
            let mut score = 0.0;
            let mut covered = 0;
            for (term, rarity) in terms.iter().zip(&rarity) {
                let count = document.text.get(term).copied().unwrap_or(0) as f64;
                let mut weight = count * (K1 + 1.0) / (count + norm);
                if document.name.contains(term) {
                    weight += NAME_WEIGHT;
                }
                if document.namespace.contains(term) {
                    weight += NAMESPACE_WEIGHT;
                }
                if weight > 0.0 {
                    covered += 1;
                }
                score += rarity * weight;
            }
            let name = document.tool.name.to_lowercase();
            let exact = name == asked || name.ends_with(&format!("__{asked}"));
            (covered > 0 || exact).then_some((exact, covered, score, document.tool))
        })
        .collect();
    matches.sort_by(|a, b| b.0.cmp(&a.0).then(b.1.cmp(&a.1)).then(b.2.total_cmp(&a.2)));
    matches.into_iter().map(|found| found.3).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tool(name: &str, description: &str) -> Definition {
        Definition::new(name, r#"{"type":"object"}"#).described(description)
    }

    fn namespace(name: &str) -> Namespace {
        Namespace {
            name: name.to_string(),
            description: None,
            instructions: None,
        }
    }

    fn names(found: &Value) -> Vec<&str> {
        found
            .as_array()
            .unwrap()
            .iter()
            .map(|tool| tool["name"].as_str().unwrap())
            .collect()
    }

    #[test]
    fn a_namespace_is_one_line_however_many_tools_it_has() {
        assert_eq!(section(&[], &[]), None);

        let mut tools: Vec<Definition> = (0..250)
            .map(|at| tool(&format!("github__t{at}"), "Does a thing."))
            .collect();
        tools.push(tool("js_only", "  Runs in scripts.\nSecond line."));
        let github = Namespace {
            instructions: Some("# GitHub\n\nIssues and pull requests.\nMore.".to_string()),
            ..namespace("github")
        };
        let section = section(&tools, &[github, namespace("unused")]).unwrap();
        let lines: Vec<&str> = section
            .strip_prefix(INTRO)
            .unwrap()
            .lines()
            .skip(1)
            .collect();
        assert_eq!(
            lines,
            [
                "Namespaces (the tool `read` of `docs` is named `docs__read`):",
                "- github (250 tools): Issues and pull requests.",
                "Tools:",
                "- js_only: Runs in scripts.",
            ]
        );
    }

    #[test]
    fn many_summaries_shrink_and_names_stay() {
        let tools: Vec<Definition> = (0..100)
            .map(|at| tool(&format!("t{at}"), &"é".repeat(500)))
            .collect();
        let section = section(&tools, &[]).unwrap();
        let summary = section
            .lines()
            .last()
            .unwrap()
            .strip_prefix("- t99: ")
            .unwrap();
        assert_eq!(summary.chars().count(), LIST_CHARS / 100);
        assert!(summary.ends_with('…'), "{summary}");
    }

    #[test]
    fn describe_gives_a_tool_or_a_namespace() {
        let tools = [tool("docs__read", "Reads a page.\nMore.")];
        let docs = Namespace {
            description: Some("The handbook.".to_string()),
            ..namespace("docs")
        };
        assert_eq!(
            describe(&tools, std::slice::from_ref(&docs), "docs__read").unwrap(),
            json!({"name": "docs__read", "description": "Reads a page.\nMore.",
                   "schema": {"type": "object"}})
        );
        assert_eq!(
            describe(&tools, std::slice::from_ref(&docs), "docs").unwrap(),
            json!({"name": "docs", "description": "The handbook.",
                   "tools": [{"name": "docs__read", "summary": "Reads a page."}]})
        );
        assert_eq!(describe(&tools, &[docs], "other"), None);
    }

    #[test]
    fn a_large_namespace_is_described_by_names() {
        let tools: Vec<Definition> = (0..100)
            .map(|at| tool(&format!("big__t{at}"), &"word ".repeat(40)))
            .collect();
        let described = describe(&tools, &[namespace("big")], "big").unwrap();
        assert_eq!(described["tools"][0], json!("big__t0"));
    }

    #[test]
    fn search_ranks_names_over_mentions_and_gives_the_best_their_schema() {
        let tools = [
            tool(
                "github__list_repos",
                "Lists repositories. Not for issues, create nothing.",
            ),
            tool("github__createIssue", "Opens one."),
            tool("github__close_issue", "Closes it."),
            tool("slack__post_message", "Posts a message."),
        ];
        let namespaces = [namespace("github"), namespace("slack")];
        let found = search(&tools, &namespaces, "create issues", None, 8).unwrap();
        assert_eq!(names(&found)[0], "github__createIssue");
        assert!(!names(&found).contains(&"slack__post_message"));
        assert!(found[0]["schema"].is_object() && found[1]["schema"].is_object());
        assert_eq!(found[2].get("schema"), None);

        let exact = search(&tools, &namespaces, "close_issue", None, 1).unwrap();
        assert_eq!(names(&exact), ["github__close_issue"]);
        let narrowed = search(&tools, &namespaces, "message issue", Some("slack"), 8).unwrap();
        assert_eq!(names(&narrowed), ["slack__post_message"]);
        assert!(search(&tools, &namespaces, "issue", Some("nope"), 8).is_err());
        assert_eq!(
            search(&tools, &namespaces, "  ", None, 8).unwrap(),
            json!([])
        );
    }
}
