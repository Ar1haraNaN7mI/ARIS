//! Score only distinct matching features. Keep no text index between reads:
//! an edit, dismissal or project switch must take effect on the next turn.
use super::{concepts::Concepts, Entry, RecallQuery, RecallReason as Why};
use std::collections::{HashMap, HashSet};

#[derive(Default)]
pub(super) struct Hit {
    pub key: (u8, u64, u64),
    pub reasons: Vec<Why>,
}

fn fold(text: &str) -> String {
    text.trim()
        .chars()
        .map(|c| match c {
            '！'..='～' => (c as u32 - 0xfee0) as u8 as char,
            _ => c,
        })
        .flat_map(char::to_lowercase)
        .collect()
}

fn cjk(c: char) -> bool {
    matches!(c, '\u{3040}'..='\u{30ff}' | '\u{3400}'..='\u{4dbf}' |
        '\u{4e00}'..='\u{9fff}' | '\u{20000}'..='\u{2fa1f}')
}

fn filler(word: &str) -> bool {
    matches!(
        word,
        "the"
            | "and"
            | "or"
            | "for"
            | "to"
            | "how"
            | "a"
            | "an"
            | "of"
            | "is"
            | "with"
            | "on"
            | "it"
            | "this"
            | "that"
            | "in"
            | "our"
            | "my"
            | "i"
            | "are"
            | "please"
            | "tell"
            | "me"
            | "about"
            | "continue"
            | "what"
            | "can"
            | "you"
            | "project"
            | "memory"
            | "use"
            | "from"
            | "do"
            | "we"
            | "be"
            | "check"
            | "项目"
            | "记忆"
            | "这个"
            | "一下"
            | "任务"
            | "继续"
            | "帮我"
            | "请问"
            | "当前"
            | "之前"
            | "我们"
            | "需要"
            | "相关"
            | "是否"
            | "要求"
            | "怎么"
            | "哪些"
            | "什么"
            | "可以"
            | "如何"
            | "根据"
            | "确认"
            | "检查"
            | "内容"
            | "核对"
            | "整理"
            | "给我"
            | "关于"
            | "本次"
            | "完成"
            | "使用"
            | "进行"
    )
}

// Borrow slices for words and overlapping CJK pairs. Even for a long note,
// allocate only for words shared with one of the two query fields.
fn words(text: &str, mut visit: impl FnMut(&str)) {
    let mut start = None;
    let mut prev = None;
    for (i, ch) in text.char_indices() {
        let pair = cjk(ch);
        if pair || !ch.is_alphanumeric() {
            if let Some(begin) = start.take() {
                visit(&text[begin..i]);
            }
        } else {
            start.get_or_insert(i);
        }
        if pair {
            if let Some(begin) = prev {
                visit(&text[begin..i + ch.len_utf8()]);
            }
            prev = Some(i);
        } else {
            prev = None;
        }
    }
    if let Some(begin) = start {
        visit(&text[begin..]);
    }
}

fn phrase(text: &str, term: &str) -> bool {
    if term.is_empty() || term.len() > text.len() {
        return false;
    }
    let word = |ch: char| ch.is_alphanumeric() && !cjk(ch);
    text.match_indices(term).any(|(i, _)| {
        !(term.chars().next().is_some_and(word) && text[..i].chars().next_back().is_some_and(word)
            || term.chars().next_back().is_some_and(word)
                && text[i + term.len()..].chars().next().is_some_and(word))
    })
}

#[derive(PartialEq, Eq, Hash)]
enum Feature {
    Word(usize),
    Concept(String),
}

#[derive(Default)]
struct Intent {
    text: String,
    tokens: HashMap<String, usize>,
    groups: HashSet<String>,
    ids: HashSet<String>,
}

impl Intent {
    fn new(
        input: &str,
        concepts: &Concepts,
        automatic: bool,
        ids_in_project: &HashSet<String>,
        primary: Option<&Self>,
    ) -> Self {
        let text = fold(input);
        let mut tokens = HashMap::new();
        words(&text, |w| {
            if !automatic || !filler(w) && (w.len() > 1 || w.bytes().all(|c| c.is_ascii_digit())) {
                if !tokens.contains_key(w) {
                    // Share term identities across fields and keep a single copy of
                    // each word in the query, even if every note contains it.
                    let index = primary
                        .and_then(|p| p.tokens.get(w))
                        .copied()
                        .unwrap_or_else(|| primary.map_or(0, |p| p.tokens.len()) + tokens.len());
                    tokens.insert(w.to_owned(), index);
                }
            }
        });
        let ids = text
            .split(|ch: char| !(ch.is_ascii_alphanumeric() || ch == '-' || ch == '_'))
            .filter(|s| ids_in_project.contains(*s))
            .map(str::to_owned)
            .collect();
        let groups = concepts.find(&text).into_iter().collect();
        Self {
            text,
            tokens,
            groups,
            ids,
        }
    }

    fn matches(
        &self,
        note: &Entry,
        title: &str,
        body: &str,
        concepts: &Concepts,
        automatic: bool,
    ) -> Matches {
        let mut found = Matches::default();
        if self.text.is_empty() {
            return found;
        }
        found.id = self.ids.contains(&note.id.to_ascii_lowercase());
        found.exact = self.text == title;
        // A short CJK keyword is useful for an explicit search. Do not use a
        // single character of an arbitrary sentence as a query.
        let single = self.text.starts_with(cjk) && self.text.chars().nth(1).is_none();
        let meaningful = !automatic || !self.tokens.is_empty() || single;
        found.title = found.exact || meaningful && phrase(title, &self.text);
        found.body = meaningful && phrase(body, &self.text);
        for (field, in_title) in [(title, true), (body, false)] {
            if !self.tokens.is_empty() {
                words(field, |word| {
                    if let Some(&index) = self.tokens.get(word) {
                        found
                            .features
                            .entry(Feature::Word(index))
                            .or_insert(in_title);
                    }
                });
            }
            // Do not scan a pasted document once per unrelated title.
            if in_title
                && !found.title
                && !found.features.is_empty()
                && title.chars().nth(1).is_some()
                && !filler(title)
                && phrase(&self.text, title)
            {
                found.title = true;
            }
            if !self.groups.is_empty() {
                for group in concepts.find(field) {
                    if self.groups.contains(&group) {
                        found
                            .features
                            .entry(Feature::Concept(group))
                            .or_insert(in_title);
                    }
                }
            }
        }
        found
    }
}

#[derive(Default)]
struct Matches {
    id: bool,
    exact: bool,
    title: bool,
    body: bool,
    features: HashMap<Feature, bool>,
}

impl Matches {
    fn score(&self, count: u64, frequency: &HashMap<&Feature, u64>) -> (u64, Vec<Why>) {
        let (mut title, mut content, mut concept, mut alias) =
            (self.title, self.body, false, false);
        let mut points = 120 * u64::from(self.title) + 30 * u64::from(self.body);
        for (feature, in_title) in &self.features {
            // Rare terms distinguish one specific decision from the many
            // entries that may mention e.g. the same product or service.
            let weight = 1 + (count / frequency[feature]).ilog2() as u64;
            let strength = match feature {
                Feature::Word(_) => {
                    if *in_title {
                        title = true
                    } else {
                        content = true
                    }
                    1
                }
                Feature::Concept(id) if id.starts_with("project:") => {
                    alias = true;
                    6
                }
                Feature::Concept(_) => {
                    concept = true;
                    4
                }
            };
            points += weight * strength * if *in_title { 4 } else { 1 };
        }
        let reasons = [
            (self.id, Why::Id),
            (title, Why::Title),
            (content, Why::Content),
            (alias, Why::ProjectAlias),
            (concept, Why::Concept),
        ]
        .into_iter()
        .filter_map(|(yes, reason)| yes.then_some(reason))
        .collect();
        (points, reasons)
    }
}

pub(super) fn rank(
    entries: &[Entry],
    concepts: &Concepts,
    query: &RecallQuery,
    automatic: bool,
) -> HashMap<String, Hit> {
    if query.primary.trim().is_empty() && query.background.trim().is_empty() {
        return HashMap::new();
    }
    let ids = entries.iter().map(|e| e.id.to_ascii_lowercase()).collect();
    // "继续执行" must not turn "执行" into a higher-priority subject
    // than the previous request. Literal operator searches stay literal.
    let primary = if automatic
        && !query.background.trim().is_empty()
        && RecallQuery::needs_subject(&query.primary)
    {
        Intent::default()
    } else {
        Intent::new(&query.primary, concepts, automatic, &ids, None)
    };
    let background = Intent::new(&query.background, concepts, automatic, &ids, Some(&primary));
    let matches: Vec<_> = entries
        .iter()
        .map(|note| {
            let title = fold(&note.title);
            let body = fold(&note.content);
            (
                primary.matches(note, &title, &body, concepts, automatic),
                background.matches(note, &title, &body, concepts, automatic),
            )
        })
        .collect();
    let mut frequency = HashMap::new();
    for (a, b) in &matches {
        for f in a
            .features
            .keys()
            .chain(b.features.keys().filter(|k| !a.features.contains_key(*k)))
        {
            *frequency.entry(f).or_insert(0u64) += 1;
        }
    }
    let count = entries.len() as u64;
    let mut hits = HashMap::new();
    for (note, (a, b)) in entries.iter().zip(&matches) {
        let (current, mut reasons) = a.score(count, &frequency);
        let (context, secondary) = b.score(count, &frequency);
        let tier = if a.id {
            5
        } else if a.exact {
            4
        } else if current > 0 {
            3
        } else if b.id || b.exact {
            2
        } else if context > 0 {
            1
        } else {
            continue;
        };
        if reasons.is_empty() {
            reasons = secondary;
        }
        if b.id || context > 0 {
            reasons.push(Why::Background);
        }
        hits.insert(
            note.id.clone(),
            Hit {
                key: (tier, current, context),
                reasons,
            },
        );
    }
    hits
}
