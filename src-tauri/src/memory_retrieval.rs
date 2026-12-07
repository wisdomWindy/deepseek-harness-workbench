use crate::store::{self, db_error, Memory, Result, Scene};
use sqlx::SqliteConnection;
use std::collections::{HashMap, HashSet};
use std::path::Path;

fn user_sentences(prompt: &str) -> Vec<&str> {
    let mut fenced = false;
    prompt.lines().take(80).filter_map(|line| {
        let line = line.trim();
        if line.starts_with("```") || line.starts_with("~~~") {
            fenced = !fenced;
            return None;
        }
        (!fenced && !line.starts_with(['>', '“', '"'])).then_some(line)
    }).flat_map(|line| line.split_inclusive(['。', '！', '？', '；']))
        .map(str::trim).filter(|sentence| !sentence.ends_with(['？', '?'])).collect()
}

pub(crate) fn durable_user_statements(prompt: &str) -> Vec<String> {
    let lines = user_sentences(prompt);
    crate::replay::extract_conventions(&lines.join("\n"), "", &[])
        .into_iter().map(|(body, _)| body).collect()
}

pub(crate) fn delivery_experience(scene: &str, evidence: &str, earlier: &[String]) -> Vec<String> {
    let evidence = user_sentences(evidence).join("\n");
    let earlier: Vec<_> = earlier.iter().map(|text| user_sentences(text).join("\n")).collect();
    crate::replay::extract_conventions("", &evidence, &earlier)
        .into_iter().map(|(body, _)| body)
        .filter(|body| crate::replay::evaluate(scene, 0, "", body, false, true).passed)
        .collect()
}

pub(crate) fn quoted_user_statement(prompt: &str, quote: &str) -> Option<String> {
    let quote = quote.trim();
    let sentence = user_sentences(prompt).into_iter().find(|sentence| *sentence == quote)?;
    if let Some(body) = durable_user_statements(sentence).into_iter().next() {
        return Some(body);
    }
    let body = ["我的长期偏好是", "我的偏好是", "我一贯", "请记住：", "请记住:", "请记住，", "我习惯"]
        .iter().find_map(|prefix| sentence.strip_prefix(prefix))?.trim();
    (body.chars().count() >= 5 && body.len() <= 1200 && crate::replay::clean(body))
        .then(|| body.to_owned())
}

pub(crate) async fn save_automatic(
    conn: &mut SqliteConnection, data: &Path, scene: &Scene, task: &str, statements: &[String],
) -> Result<()> {
    if statements.is_empty() { return Ok(()); }
    let current: bool = sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM scenes s
        LEFT JOIN scene_lifecycle l ON l.scene_id=s.id
        WHERE s.id=? AND s.session_id=? AND coalesce(l.archived,0)=0)
        AND NOT EXISTS(SELECT 1 FROM dispatch_runs WHERE turn_id=?)")
        .bind(&scene.id).bind(&scene.session_id).bind(task).fetch_one(&mut *conn).await.map_err(db_error)?;
    if !current || !store::task_project_available(&mut *conn, task, scene).await? { return Ok(()); }
    let project = match scene.root.as_deref() {
        Some(root) => match store::authorized_project(&mut *conn, &scene.id, root).await? {
            Some(id) => Some(id),
            None => return Ok(()),
        },
        None => None,
    };
    let scope = if project.is_some() { "project" } else { "private" };
    let existing: Vec<String> = sqlx::query_scalar("SELECT m.body FROM memories m
        LEFT JOIN memory_metadata d ON d.memory_id=m.id
        WHERE m.scene_id=? AND m.scope=? AND d.project_id IS ?")
        .bind(&scene.id).bind(scope).bind(&project).fetch_all(&mut *conn).await.map_err(db_error)?;
    let mut seen: HashSet<_> = existing.iter().flat_map(|body| body.lines())
        .map(crate::replay::convention_key).collect();
    for statement in statements.iter().take(3) {
        if !seen.insert(crate::replay::convention_key(statement)) { continue; }
        let id = store::id();
        let title: String = statement.split(['：', ':']).next().unwrap_or(statement)
            .trim_end_matches(['。', '！', '；']).chars().take(40).collect();
        crate::workspace::save_memory_version(data, &id, 1, statement)?;
        sqlx::query("INSERT INTO memories(id,scene_id,scope,title,body) VALUES(?,?,?,?,?)")
            .bind(&id).bind(&scene.id).bind(scope).bind(title).bind(statement)
            .execute(&mut *conn).await.map_err(db_error)?;
        sqlx::query("INSERT INTO memory_metadata(memory_id,owner_scene_id,project_id,source) VALUES(?,?,?,?)")
            .bind(&id).bind(&scene.id).bind(&project).bind(task).execute(&mut *conn).await.map_err(db_error)?;
        sqlx::query("INSERT INTO memory_versions(memory_id,revision,body) VALUES(?,1,?)")
            .bind(&id).bind(statement).execute(&mut *conn).await.map_err(db_error)?;
    }
    Ok(())
}

#[derive(Default)]
pub struct Relations {
    pub conflicts: HashMap<String, Vec<String>>,
    pub similar: HashMap<String, Vec<String>>,
}

fn normalized(value: &str) -> String {
    value
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase()
}

fn han(c: char) -> bool {
    matches!(c, '\u{3400}'..='\u{9fff}' | '\u{20000}'..='\u{323af}')
}

fn terms(text: &str, limit: usize) -> HashSet<String> {
    let text: String = text
        .chars()
        .take(limit)
        .flat_map(char::to_lowercase)
        .collect();
    let mut terms: HashSet<String> = text
        .split(|c: char| !c.is_alphanumeric() || han(c))
        .filter(|word| {
            word.len() >= 4
                && !matches!(
                    *word,
                    "with" | "from" | "that" | "this" | "have" | "what" | "please"
                )
        })
        .map(str::to_owned)
        .collect();
    let mut previous = None;
    for character in text.chars() {
        if han(character) {
            if let Some(first) = previous {
                terms.insert([first, character].into_iter().collect());
            }
            previous = Some(character);
        } else {
            previous = None;
        }
    }
    terms
}

fn facts(body: &str) -> HashMap<String, Option<String>> {
    let mut facts = HashMap::new();
    for line in body.lines().take(80) {
        let line = line
            .trim()
            .trim_start_matches("- ")
            .trim_start_matches("* ");
        if let Some((key, value)) = line.split_once(['：', ':']) {
            let key = normalized(key.trim_matches('*'));
            let value = normalized(value);
            if key.chars().count() >= 2
                && key.chars().count() <= 48
                && !value.is_empty()
                && value.chars().count() <= 120
                && !key.contains(['/', '#', '。', '？', '?'])
                && !value.starts_with("//")
            {
                let entry = facts.entry(key).or_insert_with(|| Some(value.clone()));
                if entry.as_ref() != Some(&value) {
                    *entry = None;
                }
            }
        }
    }
    facts
}

type Groups<'a> = HashMap<String, Vec<(&'a str, String)>>;

fn peers(groups: Groups<'_>, different_values: bool) -> HashMap<String, Vec<String>> {
    let mut links: HashMap<String, Vec<String>> = HashMap::new();
    for members in groups.into_values() {
        let Some((_, first_value)) = members.first() else {
            continue;
        };
        let first: Vec<_> = members.iter().take(6).collect();
        let opposite: Vec<_> = members
            .iter()
            .filter(|(_, value)| value != first_value)
            .take(5)
            .collect();
        for (id, value) in &members {
            let candidates = if different_values && value == first_value {
                &opposite
            } else {
                &first
            };
            for (peer, _) in candidates
                .iter()
                .copied()
                .filter(|(peer, other)| peer != id && ((*other != *value) == different_values))
                .take(5)
            {
                let list = links.entry((*id).to_owned()).or_default();
                if list.len() < 5 && !list.iter().any(|link| link == *peer) {
                    list.push((*peer).to_owned());
                }
            }
        }
    }
    links
}

pub fn relations(records: &[Memory]) -> Relations {
    let mut conflicts = HashMap::new();
    let mut similar = HashMap::new();
    for memory in records {
        let body = normalized(&memory.body);
        conflicts
            .entry(format!("title:{}", normalized(&memory.title)))
            .or_insert_with(Vec::new)
            .push((memory.id.as_str(), body.clone()));
        let facts = facts(&memory.body);
        let scope = &memory.scope;
        let label = memory.project_name.as_deref().unwrap_or_default();
        if !body.is_empty() {
            let mut lines = memory
                .body
                .lines()
                .map(|line| {
                    let line = line
                        .trim()
                        .trim_start_matches("- ")
                        .trim_start_matches("* ");
                    normalized(&line.replace('：', ":")).replace(": ", ":")
                })
                .filter(|line| !line.is_empty())
                .collect::<Vec<_>>();
            lines.sort_unstable();
            similar
                .entry(format!("{scope}:{label}:{}", lines.join("\n")))
                .or_insert_with(Vec::new)
                .push((memory.id.as_str(), String::new()));
        }
        for (key, value) in facts {
            if let Some(value) = value {
                conflicts
                    .entry(format!("fact:{key}"))
                    .or_insert_with(Vec::new)
                    .push((memory.id.as_str(), value));
            }
        }
    }
    Relations {
        conflicts: peers(conflicts, true),
        similar: peers(similar, false),
    }
}

fn trigrams(text: &str, limit: usize) -> HashSet<[char; 3]> {
    let mut result = HashSet::new();
    for word in text.split(|c: char| !c.is_alphanumeric()) {
        let letters: Vec<_> = word
            .chars()
            .take(limit)
            .flat_map(char::to_lowercase)
            .collect();
        for window in letters.windows(3) {
            result.insert([window[0], window[1], window[2]]);
            if result.len() == limit {
                return result;
            }
        }
    }
    result
}

pub fn matching(mut records: Vec<Memory>, prompt: &str) -> Vec<Memory> {
    let query = normalized(prompt);
    if query.is_empty() {
        return records;
    }
    let query_terms = terms(&query, 4096);
    let query_grams = trigrams(&query, 600);
    let mut matched: Vec<_> = records
        .drain(..)
        .filter_map(|memory| {
            let title = normalized(&memory.title);
            let excerpt: String = memory.body.chars().take(2400).collect();
            let exact = !title.is_empty() && (query.contains(&title) || title.contains(&query));
            let body_match = query.chars().count() >= 2 && normalized(&excerpt).contains(&query);
            let in_title = terms(&title, 200).intersection(&query_terms).count();
            let in_body = terms(&excerpt, 2400).intersection(&query_terms).count();
            let title_grams = trigrams(&title, 160);
            let overlap = title_grams.intersection(&query_grams).count();
            let fuzzy = overlap >= 2 && overlap * 2 >= title_grams.len().max(query_grams.len());
            if !exact && !body_match && in_title == 0 && in_body < 2 && !fuzzy {
                return None;
            }
            let score = usize::from(exact) * 100
                + usize::from(body_match) * 15
                + in_title * 5
                + in_body
                + if fuzzy { overlap } else { 0 };
            Some((score, memory))
        })
        .collect();
    matched.sort_by_key(|(score, _)| std::cmp::Reverse(*score));
    matched.into_iter().map(|(_, memory)| memory).collect()
}

pub fn rank(mut records: Vec<Memory>, prompt: &str, excluded: &HashSet<String>) -> Vec<Memory> {
    if prompt.trim().is_empty() {
        return Vec::new();
    }
    let relations = relations(&records);
    records.retain(|memory| {
        !excluded.contains(&memory.id) && !relations.conflicts.contains_key(&memory.id)
    });
    let mut titles = HashSet::new();
    matching(records, prompt)
        .into_iter()
        .filter(|memory| titles.insert(normalized(&memory.title)))
        .take(8)
        .collect()
}

#[cfg(test)]
#[tokio::test]
async fn automatic_memory_deduplicates_and_only_recalls_inside_the_scene() {
    let data = tempfile::tempdir().unwrap();
    let pool = store::open(&data.path().join("memory.sqlite3")).await.unwrap();
    let scene = store::scene(&pool, "code").await.unwrap();
    let prompt = "以后校对文档时保留出处链接。\n> 以后保存引用中的要求。\n```\n以后保存代码中的要求。\n```";
    let mut statements = durable_user_statements(prompt);
    assert_eq!(statements, ["校对文档时保留出处链接。"]);
    assert!(quoted_user_statement(prompt, "以后保存引用中的要求。").is_none());
    assert!(quoted_user_statement(prompt, "以后保存代码中的要求。").is_none());
    statements.push(quoted_user_statement("我习惯用短段落总结会议。", "我习惯用短段落总结会议。").unwrap());
    let mut tx = pool.begin().await.unwrap();
    for _ in 0..2 {
        save_automatic(&mut tx, data.path(), &scene, "fixture", &statements).await.unwrap();
    }
    tx.commit().await.unwrap();
    let records = store::eligible_memories(&pool, &scene.id, None).await.unwrap();
    assert_eq!(records.len(), 2);
    assert_eq!(rank(records, "校对文档并核对出处链接", &HashSet::new())[0].body, statements[0]);
    assert!(store::eligible_memories(&pool, "docs", None).await.unwrap().is_empty());
}
