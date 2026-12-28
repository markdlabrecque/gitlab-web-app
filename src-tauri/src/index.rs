//! The in-memory index and its ranking.

use std::cmp::Reverse;
use std::collections::{HashMap, HashSet};

use nucleo_matcher::{Config, Matcher, Utf32Str};
use serde::{Deserialize, Serialize};

const MAX_RESULTS: usize = 50;
/// Shorter words match too much to be worth fuzzy matching.
const MIN_FUZZY_CHARS: usize = 3;
/// Out of the 16 points nucleo gives each matched character, before gap penalties.
const MIN_FUZZY_SCORE_PER_CHAR: usize = 13;
const ACTIVITY_WINDOW_SECS: i64 = 90 * 24 * 60 * 60;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    Project,
    Group,
    Issue,
    MergeRequest,
}

impl Kind {
    pub fn as_str(self) -> &'static str {
        match self {
            Kind::Project => "project",
            Kind::Group => "group",
            Kind::Issue => "issue",
            Kind::MergeRequest => "merge_request",
        }
    }

    pub fn parse(text: &str) -> Option<Self> {
        [Kind::Project, Kind::Group, Kind::Issue, Kind::MergeRequest]
            .into_iter()
            .find(|kind| kind.as_str() == text)
    }

    fn is_work(self) -> bool {
        matches!(self, Kind::Issue | Kind::MergeRequest)
    }
}

pub type Key = (Kind, i64);

#[derive(Debug, Clone, PartialEq)]
pub struct Item {
    pub kind: Kind,
    pub id: i64,
    pub project_id: Option<i64>,
    /// The number shown after `#` or `!`.
    pub iid: Option<i64>,
    pub title: String,
    /// Full path of the project or group; for issues and merge requests, of their project.
    pub namespace: String,
    /// Path of the page on the GitLab host.
    pub web_path: String,
    pub state: String,
    pub archived: bool,
    pub labels: Vec<String>,
    pub people: Vec<String>,
    /// The user is author, assignee or reviewer.
    pub mine: bool,
    pub assigned_to_me: bool,
    pub created_at: i64,
    pub updated_at: i64,
}

impl Item {
    fn is_open(&self) -> bool {
        !self.kind.is_work() || self.state == "opened"
    }
}

/// What makes a project the user's own, besides open work assigned to them.
#[derive(Debug, Default, Clone)]
pub struct Involvement {
    pub starred: HashSet<i64>,
    /// Project ID to the time of the user's last activity in it.
    pub activity: HashMap<i64, i64>,
}

struct Entry {
    item: Item,
    title: String,
    namespace: String,
}

impl Entry {
    fn new(item: Item) -> Self {
        Self {
            title: item.title.to_lowercase(),
            namespace: item.namespace.to_lowercase(),
            item,
        }
    }
}

#[derive(Debug, Serialize)]
pub struct Hit {
    pub kind: Kind,
    pub id: i64,
    pub iid: Option<i64>,
    pub title: String,
    pub namespace: String,
    pub state: String,
    pub archived: bool,
}

#[derive(Default)]
pub struct Index {
    entries: Vec<Entry>,
    positions: HashMap<Key, usize>,
    picks: HashMap<Key, i64>,
    my_projects: HashSet<i64>,
    archived_projects: HashSet<i64>,
}

impl Index {
    pub fn new(items: Vec<Item>, picks: HashMap<Key, i64>) -> Self {
        let mut index = Self {
            picks,
            ..Self::default()
        };
        index.upsert(items);
        index
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn upsert(&mut self, items: Vec<Item>) {
        for item in items {
            if item.kind == Kind::Project {
                if item.archived {
                    self.archived_projects.insert(item.id);
                } else {
                    self.archived_projects.remove(&item.id);
                }
            }
            let key = (item.kind, item.id);
            let entry = Entry::new(item);
            match self.positions.get(&key) {
                Some(&position) => self.entries[position] = entry,
                None => {
                    self.positions.insert(key, self.entries.len());
                    self.entries.push(entry);
                }
            }
        }
    }

    pub fn get(&self, key: Key) -> Option<&Item> {
        self.positions.get(&key).map(|&i| &self.entries[i].item)
    }

    pub fn pick(&mut self, key: Key, at: i64) {
        self.picks.insert(key, at);
    }

    pub fn set_involvement(&mut self, involvement: &Involvement, now: i64) {
        let active = involvement
            .activity
            .iter()
            .filter(|(_, &at)| at >= now - ACTIVITY_WINDOW_SECS)
            .map(|(&id, _)| id);
        let assigned = self
            .entries
            .iter()
            .map(|entry| &entry.item)
            .filter(|item| item.assigned_to_me && item.is_open())
            .filter_map(|item| item.project_id);
        self.my_projects = active
            .chain(assigned)
            .chain(involvement.starred.iter().copied())
            .collect();
    }

    fn is_mine(&self, item: &Item) -> bool {
        match item.kind {
            Kind::Project => self.my_projects.contains(&item.id),
            Kind::Group => false,
            Kind::Issue | Kind::MergeRequest => item.mine,
        }
    }

    fn is_archived(&self, item: &Item) -> bool {
        item.archived
            || item
                .project_id
                .is_some_and(|id| self.archived_projects.contains(&id))
    }

    pub fn search(&self, text: &str) -> Vec<Hit> {
        let query = Query::parse(text);
        if query.is_empty() {
            return self.recent_picks();
        }
        let mut matcher = Matcher::new(Config::DEFAULT);
        let mut found: Vec<_> = self
            .entries
            .iter()
            .filter_map(|entry| {
                let text_match = query.matches(entry, &mut matcher)?;
                let item = &entry.item;
                let rank = (
                    text_match,
                    self.picks.get(&(item.kind, item.id)).copied(),
                    self.is_mine(item),
                    !self.is_archived(item),
                    item.is_open(),
                    item.updated_at,
                );
                Some((Reverse(rank), item))
            })
            .collect();
        found.sort_by_key(|(rank, item)| (*rank, item.id));
        found.truncate(MAX_RESULTS);
        found.into_iter().map(|(_, item)| self.hit(item)).collect()
    }

    fn recent_picks(&self) -> Vec<Hit> {
        let mut picks: Vec<_> = self
            .picks
            .iter()
            .filter_map(|(&key, &at)| Some((Reverse(at), self.get(key)?)))
            .collect();
        picks.sort_by_key(|(at, item)| (*at, item.id));
        picks.truncate(MAX_RESULTS);
        picks.into_iter().map(|(_, item)| self.hit(item)).collect()
    }

    fn hit(&self, item: &Item) -> Hit {
        Hit {
            kind: item.kind,
            id: item.id,
            iid: item.iid,
            title: item.title.clone(),
            namespace: item.namespace.clone(),
            state: item.state.clone(),
            archived: self.is_archived(item),
        }
    }
}

/// How well the text matched, best last.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Tier {
    Fuzzy(u16),
    Inside,
    WordStart,
    Prefix,
    Exact,
}

#[derive(Debug, Default, PartialEq)]
struct Query {
    kind: Option<Kind>,
    /// Digits typed after `#` or `!`.
    number: String,
    words: Vec<String>,
}

impl Query {
    /// `#12` and `!12` pick a kind and a number, also straight after a path (`group/project#12`).
    fn parse(text: &str) -> Self {
        let mut query = Self::default();
        for token in text.split_whitespace() {
            let token = token.to_lowercase();
            if let Some(at) = token.find(['#', '!']) {
                let (word, number) = (&token[..at], &token[at + 1..]);
                let is_reference = number.chars().all(|c| c.is_ascii_digit())
                    && (word.is_empty() || !number.is_empty());
                if is_reference {
                    query.kind = Some(if token[at..].starts_with('#') {
                        Kind::Issue
                    } else {
                        Kind::MergeRequest
                    });
                    query.number = number.to_owned();
                    if !word.is_empty() {
                        query.words.push(word.to_owned());
                    }
                    continue;
                }
            }
            query.words.push(token);
        }
        query
    }

    fn is_empty(&self) -> bool {
        self.kind.is_none() && self.words.is_empty()
    }

    fn matches(&self, entry: &Entry, matcher: &mut Matcher) -> Option<Tier> {
        if self.kind.is_some_and(|kind| kind != entry.item.kind) {
            return None;
        }
        let number = if self.number.is_empty() {
            Tier::Exact
        } else {
            let iid = entry.item.iid?.to_string();
            if iid == self.number {
                Tier::Exact
            } else if iid.starts_with(&self.number) {
                Tier::WordStart
            } else {
                return None;
            }
        };
        Some(number.min(self.match_words(entry, matcher)?))
    }

    fn match_words(&self, entry: &Entry, matcher: &mut Matcher) -> Option<Tier> {
        if self.words.is_empty() {
            return Some(Tier::Exact);
        }
        let phrase = self.words.join(" ");
        let is_work = entry.item.kind.is_work();
        let is_number = is_work && entry.item.iid.is_some_and(|iid| iid.to_string() == phrase);
        // The path only names the item itself for projects and groups.
        let is_path = !is_work
            && (entry.namespace == phrase
                || entry.namespace.rsplit('/').next() == Some(phrase.as_str()));
        if entry.title == phrase || is_number || is_path {
            return Some(Tier::Exact);
        }
        if entry.title.starts_with(&phrase) || (!is_work && entry.namespace.starts_with(&phrase)) {
            return Some(Tier::Prefix);
        }
        self.words
            .iter()
            .map(|word| match_word(word, entry, matcher))
            .try_fold(Tier::Exact, |worst, tier| Some(worst.min(tier?)))
    }
}

fn match_word(word: &str, entry: &Entry, matcher: &mut Matcher) -> Option<Tier> {
    let is_work = entry.item.kind.is_work();
    let in_title = find_word(word, &entry.title);
    let in_namespace = find_word(word, &entry.namespace).map(|tier| {
        // Naming the project is weaker evidence than naming the issue.
        if is_work {
            Tier::Inside
        } else {
            tier
        }
    });
    let is_number = is_work && entry.item.iid.is_some_and(|iid| iid.to_string() == word);
    let number = is_number.then_some(Tier::WordStart);
    in_title.max(in_namespace).max(number).or_else(|| {
        let by_title = fuzzy(word, &entry.title, matcher);
        let by_namespace = if is_work {
            None
        } else {
            fuzzy(word, &entry.namespace, matcher)
        };
        by_title.max(by_namespace)
    })
}

fn find_word(word: &str, text: &str) -> Option<Tier> {
    let mut best = None;
    for (at, _) in text.match_indices(word) {
        let before = text[..at].chars().next_back();
        if before.is_none_or(|c| !c.is_alphanumeric()) {
            return Some(Tier::WordStart);
        }
        best = Some(Tier::Inside);
    }
    best
}

fn fuzzy(word: &str, text: &str, matcher: &mut Matcher) -> Option<Tier> {
    let length = word.chars().count();
    if length < MIN_FUZZY_CHARS {
        return None;
    }
    let (mut text_buffer, mut word_buffer) = (Vec::new(), Vec::new());
    let score = matcher.fuzzy_match(
        Utf32Str::new(text, &mut text_buffer),
        Utf32Str::new(word, &mut word_buffer),
    )?;
    (usize::from(score) >= length * MIN_FUZZY_SCORE_PER_CHAR).then_some(Tier::Fuzzy(score))
}

#[cfg(test)]
pub mod tests {
    use super::*;

    pub fn item(kind: Kind, id: i64, title: &str, namespace: &str) -> Item {
        let work = kind.is_work();
        Item {
            kind,
            id,
            project_id: work.then_some(1),
            iid: work.then_some(id),
            title: title.into(),
            namespace: namespace.into(),
            web_path: format!("/{namespace}/{id}"),
            state: if work { "opened" } else { "" }.into(),
            archived: false,
            labels: vec![],
            people: vec![],
            mine: false,
            assigned_to_me: false,
            created_at: 0,
            updated_at: 0,
        }
    }

    fn issue(id: i64, title: &str) -> Item {
        item(Kind::Issue, id, title, "acme/shop")
    }

    fn index(items: Vec<Item>) -> Index {
        Index::new(items, HashMap::new())
    }

    fn ids(index: &Index, query: &str) -> Vec<i64> {
        index.search(query).iter().map(|hit| hit.id).collect()
    }

    #[test]
    fn better_text_matches_come_first() {
        let index = index(vec![
            issue(1, "Fix the prelogin hook"),
            issue(2, "Broken login page"),
            issue(3, "Login fails on Safari"),
            issue(4, "Login"),
            issue(5, "Unrelated"),
        ]);
        assert_eq!(ids(&index, "login"), [4, 3, 2, 1]);
    }

    #[test]
    fn ties_go_to_picks_then_mine_then_unarchived_then_open_then_recent() {
        let mut archived = issue(1, "Deploy a");
        archived.project_id = Some(9);
        archived.updated_at = 100;
        let mut closed = issue(2, "Deploy b");
        closed.state = "closed".into();
        closed.updated_at = 90;
        let mut old = issue(3, "Deploy c");
        old.updated_at = 1;
        let mut recent = issue(4, "Deploy d");
        recent.updated_at = 2;
        let mut mine = issue(5, "Deploy e");
        mine.mine = true;
        let mut project = item(Kind::Project, 9, "Attic", "acme/attic");
        project.archived = true;

        let mut index = index(vec![
            archived,
            closed,
            old,
            recent,
            mine,
            issue(6, "Deploy f"),
            issue(7, "Deploy g"),
            project,
        ]);
        index.pick((Kind::Issue, 6), 10);
        index.pick((Kind::Issue, 7), 20);
        assert_eq!(ids(&index, "deploy"), [7, 6, 5, 4, 3, 2, 1]);
    }

    #[test]
    fn numbers_narrow_to_issues_or_merge_requests() {
        let index = index(vec![
            issue(12, "Something"),
            issue(123, "Something else"),
            item(Kind::MergeRequest, 12, "Change", "acme/shop"),
            item(Kind::Issue, 500, "Other", "acme/blog"),
        ]);
        assert_eq!(ids(&index, "#12"), [12, 123]);
        assert_eq!(index.search("!12")[0].kind, Kind::MergeRequest);
        assert_eq!(index.search("12").len(), 2);
        assert_eq!(ids(&index, "acme/shop#123"), [123]);
        assert_eq!(ids(&index, "blog#"), [] as [i64; 0]);
        assert_eq!(ids(&index, "# other"), [500]);
    }

    #[test]
    fn finds_projects_by_path_and_tolerates_typos() {
        let index = index(vec![
            item(Kind::Project, 1, "Web Shop", "acme/retail/shop"),
            item(Kind::Project, 2, "Infrastructure", "ops/infra"),
            issue(3, "Restyle the basket"),
        ]);
        assert_eq!(ids(&index, "acme/retail/shop"), [1]);
        assert_eq!(ids(&index, "shop")[0], 1);
        assert_eq!(ids(&index, "infrastrcture"), [2]);
        assert_eq!(ids(&index, "zzzz"), [] as [i64; 0]);
    }

    #[test]
    fn projects_become_mine_through_stars_activity_or_assigned_work() {
        let now = 1_000_000_000;
        let mut assigned = issue(50, "Task");
        assigned.assigned_to_me = true;
        assigned.project_id = Some(3);
        let mut index = index(
            (1..=5)
                .map(|id| item(Kind::Project, id, &format!("App {id}"), &format!("x/a{id}")))
                .chain([assigned])
                .collect(),
        );
        index.set_involvement(
            &Involvement {
                starred: [1].into(),
                activity: [(2, now - 10), (4, now - ACTIVITY_WINDOW_SECS - 1)].into(),
            },
            now,
        );
        let mut mine: Vec<_> = index.my_projects.iter().copied().collect();
        mine.sort();
        assert_eq!(mine, [1, 2, 3]);
    }

    #[test]
    fn empty_query_lists_recent_picks_that_still_exist() {
        let mut index = index(vec![issue(1, "a"), issue(2, "b"), issue(3, "c")]);
        index.pick((Kind::Issue, 1), 10);
        index.pick((Kind::Issue, 2), 20);
        index.pick((Kind::Issue, 99), 30);
        assert_eq!(ids(&index, "  "), [2, 1]);
    }

    #[test]
    fn handles_non_ascii_text() {
        let index = index(vec![issue(1, "Équipe déploiement 🚀")]);
        assert_eq!(ids(&index, "DÉPLOI"), [1]);
        assert_eq!(ids(&index, "é#"), [] as [i64; 0]);
    }
}
