//! Copies what the user can see in GitLab into the index.

use std::sync::{Mutex, MutexGuard, PoisonError, RwLock};

use chrono::{DateTime, SecondsFormat, Utc};
use serde_json::Value;
use url::Url;

use crate::gitlab::{self, Client};
use crate::index::{Index, Item, Kind};
use crate::store::Store;

const DAY: i64 = 24 * 60 * 60;
const FULL_SYNC_EVERY: i64 = 7 * DAY;
const ACTIVITY_DAYS: i64 = 90;
/// Overlap between incremental syncs, for changes that landed while the last one started.
const OVERLAP: i64 = 60;

#[derive(Debug)]
pub enum Error {
    GitLab(gitlab::Error),
    Storage(rusqlite::Error),
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        match self {
            Error::GitLab(error) => error.fmt(f),
            Error::Storage(error) => write!(f, "Can't store the index: {error}"),
        }
    }
}

impl From<gitlab::Error> for Error {
    fn from(error: gitlab::Error) -> Self {
        Error::GitLab(error)
    }
}

impl From<rusqlite::Error> for Error {
    fn from(error: rusqlite::Error) -> Self {
        Error::Storage(error)
    }
}

type Result<T> = std::result::Result<T, Error>;

/// The index on disk and in memory. Lock `store` before `index` when holding both.
pub struct Data {
    store: Mutex<Store>,
    pub index: RwLock<Index>,
}

impl Data {
    pub fn load(store: Store) -> rusqlite::Result<Self> {
        let index = build_index(&store)?;
        Ok(Self {
            store: Mutex::new(store),
            index: RwLock::new(index),
        })
    }

    pub fn store(&self) -> MutexGuard<'_, Store> {
        self.store.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn update_index(&self, change: impl FnOnce(&mut Index)) {
        change(&mut self.index.write().unwrap_or_else(PoisonError::into_inner));
    }

    pub fn pick(&self, key: crate::index::Key) -> rusqlite::Result<()> {
        let now = Utc::now().timestamp_millis();
        self.store().pick(key, now)?;
        self.update_index(|index| index.pick(key, now));
        Ok(())
    }

    /// Forgets the index if it came from another GitLab.
    pub fn claim_for(&self, gitlab: &Url) -> rusqlite::Result<()> {
        self.claim("gitlab", gitlab.as_str())
    }

    fn claim(&self, key: &str, owner: &str) -> rusqlite::Result<()> {
        let mut store = self.store();
        let current = store.meta(key)?;
        if current.as_deref() == Some(owner) {
            return Ok(());
        }
        if current.is_some() {
            let gitlab = store.meta("gitlab")?;
            store.clear()?;
            if let Some(gitlab) = gitlab {
                store.set_meta("gitlab", gitlab)?;
            }
            self.update_index(|index| *index = Index::default());
        }
        store.set_meta(key, owner)
    }

    fn save(&self, items: Vec<Item>, run: i64) -> Result<()> {
        self.store().upsert(&items, run)?;
        self.update_index(|index| index.upsert(items));
        Ok(())
    }

    fn refresh_involvement(&self) -> Result<()> {
        let involvement = self.store().involvement()?;
        self.update_index(|index| index.set_involvement(&involvement, Utc::now().timestamp()));
        Ok(())
    }

    fn reload(&self) -> Result<()> {
        let store = self.store();
        let index = build_index(&store)?;
        self.update_index(|current| *current = index);
        Ok(())
    }
}

fn build_index(store: &Store) -> rusqlite::Result<Index> {
    let mut index = Index::new(store.items()?, store.picks()?);
    index.set_involvement(&store.involvement()?, Utc::now().timestamp());
    Ok(index)
}

/// Brings the index up to date. A full sync also drops what is gone; it runs weekly, or if `full`.
/// `on_progress` runs after each stored page.
pub fn sync(data: &Data, client: &Client, full: bool, on_progress: &dyn Fn()) -> Result<()> {
    let user = client.get(&client.url("user", &[]))?;
    let me = user.body["id"]
        .as_i64()
        .ok_or_else(|| gitlab::Error::BadResponse("no user ID".into()))?;
    data.claim("user", &me.to_string())?;

    let now = Utc::now().timestamp();
    let started = user.date.unwrap_or(now);
    let (last_sync, last_full, last_run) = {
        let store = data.store();
        (
            store.meta_number("synced_at")?,
            store.meta_number("full_sync_at")?,
            store.meta_number("run")?.unwrap_or(0),
        )
    };
    let since = match (last_sync, last_full) {
        (Some(sync), Some(at)) if !full && now - at < FULL_SYNC_EVERY => Some(sync - OVERLAP),
        _ => None,
    };
    let run = if since.is_none() {
        data.store().set_meta("run", last_run + 1)?;
        last_run + 1
    } else {
        last_run
    };

    sync_involvement(data, client, since.unwrap_or(started - ACTIVITY_DAYS * DAY))?;

    let since = since.map(timestamp);
    let changed: Vec<(&str, &str)> = since
        .iter()
        .map(|t| ("updated_after", t.as_str()))
        .collect();
    let recent_first = [
        ("per_page", "100"),
        ("order_by", "updated_at"),
        ("sort", "desc"),
    ];

    let projects = if since.is_some() {
        client.url("projects", &[&recent_first[..], &changed].concat())
    } else {
        // Offset pages stop at 50,000 projects; keyset pages only sort by ID.
        let keyset = [
            ("per_page", "100"),
            ("pagination", "keyset"),
            ("order_by", "id"),
            ("sort", "desc"),
        ];
        client.url("projects", &keyset)
    };
    let groups = client.url("groups", &[("per_page", "100"), ("all_available", "true")]);
    let everything = [
        ("scope", "all"),
        ("state", "all"),
        ("non_archived", "false"),
    ];
    let work = [&recent_first[..], &everything, &changed].concat();

    let batches = [
        vec![(Kind::Project, projects)],
        vec![(Kind::Group, groups)],
        // Alternates between the two, so recent items of both arrive early.
        vec![
            (Kind::Issue, client.url("issues", &work)),
            (Kind::MergeRequest, client.url("merge_requests", &work)),
        ],
    ];
    for mut pages in batches {
        while !pages.is_empty() {
            let mut next_pages = Vec::new();
            for (kind, url) in pages {
                let page = client.get(&url)?;
                let items = list(&page.body)?
                    .iter()
                    .filter_map(|json| parse_item(kind, json, me))
                    .collect();
                data.save(items, run)?;
                on_progress();
                next_pages.extend(page.next.map(|next| (kind, next)));
            }
            pages = next_pages;
        }
        data.refresh_involvement()?;
    }

    {
        let store = data.store();
        if since.is_none() {
            store.sweep(run)?;
            store.set_meta("full_sync_at", now)?;
        }
        store.set_meta("synced_at", started)?;
    }
    if since.is_none() {
        data.reload()?;
    }
    Ok(())
}

/// Stars and recent activity decide which projects are the user's own.
fn sync_involvement(data: &Data, client: &Client, since: i64) -> Result<()> {
    let mut starred = Vec::new();
    let query = [("starred", "true"), ("simple", "true"), ("per_page", "100")];
    let mut next = Some(client.url("projects", &query));
    while let Some(url) = next {
        let page = client.get(&url)?;
        starred.extend(list(&page.body)?.iter().filter_map(|p| p["id"].as_i64()));
        next = page.next;
    }
    data.store().set_starred(&starred)?;

    // `after` leaves out the day itself.
    let day_before = DateTime::from_timestamp(since - DAY, 0)
        .unwrap_or_default()
        .format("%Y-%m-%d")
        .to_string();
    let query = [("after", day_before.as_str()), ("per_page", "100")];
    let mut next = Some(client.url("events", &query));
    while let Some(url) = next {
        let page = match client.get(&url) {
            Ok(page) => page,
            // Only affects ranking, so an instance that refuses is no reason to stop.
            Err(gitlab::Error::Forbidden | gitlab::Error::Status(400..=499)) => break,
            Err(error) => return Err(error.into()),
        };
        let activity: Vec<_> = list(&page.body)?
            .iter()
            .filter_map(|event| Some((event["project_id"].as_i64()?, time(&event["created_at"]))))
            .collect();
        data.store().add_activity(&activity)?;
        next = page.next;
    }
    data.refresh_involvement()
}

fn list(body: &Value) -> Result<&Vec<Value>> {
    body.as_array()
        .ok_or_else(|| gitlab::Error::BadResponse("expected a list".into()).into())
}

fn timestamp(seconds: i64) -> String {
    DateTime::from_timestamp(seconds, 0)
        .unwrap_or_default()
        .to_rfc3339_opts(SecondsFormat::Secs, true)
}

fn time(json: &Value) -> i64 {
    json.as_str()
        .and_then(|text| DateTime::parse_from_rfc3339(text).ok())
        .map_or(0, |time| time.timestamp())
}

fn parse_item(kind: Kind, json: &Value, me: i64) -> Option<Item> {
    let text = |key: &str| json[key].as_str().unwrap_or_default().to_owned();
    let web_path = Url::parse(json["web_url"].as_str()?)
        .ok()?
        .path()
        .to_owned();
    let is_me = |person: &Value| person["id"].as_i64() == Some(me);
    let people = |key: &str| json[key].as_array().into_iter().flatten();

    let mut item = Item {
        kind,
        id: json["id"].as_i64()?,
        project_id: None,
        iid: None,
        title: text("name"),
        namespace: String::new(),
        web_path,
        state: String::new(),
        archived: json["archived"].as_bool().unwrap_or(false),
        labels: vec![],
        people: vec![],
        mine: false,
        assigned_to_me: false,
        created_at: time(&json["created_at"]),
        updated_at: time(&json["updated_at"]),
    };
    match kind {
        Kind::Project => {
            item.namespace = text("path_with_namespace");
            item.updated_at = time(&json["last_activity_at"]).max(item.updated_at);
        }
        Kind::Group => item.namespace = text("full_path"),
        Kind::Issue | Kind::MergeRequest => {
            item.title = text("title");
            item.state = text("state");
            item.project_id = json["project_id"].as_i64();
            item.iid = json["iid"].as_i64();
            let reference = json["references"]["full"].as_str().unwrap_or_default();
            item.namespace = reference
                .rsplit_once(['#', '!'])
                .map_or(reference, |(path, _)| path)
                .to_owned();
            item.labels = people("labels")
                .filter_map(|label| label.as_str().map(str::to_owned))
                .collect();
            item.assigned_to_me = people("assignees").any(is_me);
            let everyone: Vec<_> = [&json["author"]]
                .into_iter()
                .chain(people("assignees"))
                .chain(people("reviewers"))
                .collect();
            item.mine = everyone.iter().any(|person| is_me(person));
            item.people = everyone
                .iter()
                .filter_map(|person| person["name"].as_str().map(str::to_owned))
                .collect();
            item.people.sort();
            item.people.dedup();
        }
    }
    Some(item)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::io::{BufRead, BufReader, Write};
    use std::net::TcpListener;
    use std::sync::Arc;

    /// A made-up GitLab with two items per page.
    #[derive(Default)]
    struct Fake {
        projects: Vec<Value>,
        groups: Vec<Value>,
        issues: Vec<Value>,
        merge_requests: Vec<Value>,
        events: Vec<Value>,
        user: i64,
        /// Statuses to answer with before behaving.
        failures: Vec<u16>,
        requests: Vec<String>,
    }

    fn serve(fake: Fake) -> (Url, Arc<Mutex<Fake>>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let base = Url::parse(&format!("http://{}/", listener.local_addr().unwrap())).unwrap();
        let shared = Arc::new(Mutex::new(fake));
        let (fake, url) = (shared.clone(), base.clone());
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let mut stream = stream.unwrap();
                let mut lines = BufReader::new(stream.try_clone().unwrap()).lines();
                let Some(Ok(request)) = lines.next() else {
                    continue;
                };
                let headers: Vec<_> = lines
                    .map_while(|line| line.ok().filter(|line| !line.is_empty()))
                    .collect();
                assert!(headers
                    .iter()
                    .any(|h| h.eq_ignore_ascii_case("authorization: Bearer secret")));
                let target = url.join(request.split(' ').nth(1).unwrap()).unwrap();
                let answer = fake.lock().unwrap().answer(target);
                stream.write_all(answer.as_bytes()).unwrap();
            }
        });
        (base, shared)
    }

    impl Fake {
        fn answer(&mut self, url: Url) -> String {
            self.requests
                .push(url[url::Position::BeforePath..].to_owned());
            if !self.failures.is_empty() {
                let status = self.failures.remove(0);
                return format!(
                    "HTTP/1.1 {status} Nope\r\nRetry-After: 0\r\nLocation: /elsewhere\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                );
            }
            let param = |name: &str| {
                url.query_pairs()
                    .find(|(key, _)| key == name)
                    .map(|(_, value)| value.into_owned())
            };
            let all = match url.path().trim_start_matches("/api/v4/") {
                "user" => return reply(&json!({ "id": self.user }), ""),
                "projects" if param("starred").is_some() => vec![],
                "projects" => self.projects.clone(),
                "groups" => self.groups.clone(),
                "issues" => self.issues.clone(),
                "merge_requests" => self.merge_requests.clone(),
                "events" => self.events.clone(),
                path => panic!("unexpected request: {path}"),
            };
            let after = param("updated_after").map_or(0, |text| time(&json!(text)));
            let matching: Vec<_> = all
                .into_iter()
                .filter(|item| after == 0 || time(&item["updated_at"]) > after)
                .collect();
            let page: usize = param("page").map_or(1, |page| page.parse().unwrap());
            let items: Vec<_> = matching.iter().skip((page - 1) * 2).take(2).collect();
            let mut link = String::new();
            if matching.len() > page * 2 {
                let mut next = url.clone();
                let rest: Vec<_> = url
                    .query_pairs()
                    .into_owned()
                    .filter(|(key, _)| key != "page")
                    .collect();
                next.query_pairs_mut()
                    .clear()
                    .extend_pairs(rest)
                    .append_pair("page", &(page + 1).to_string());
                link = format!("Link: <{next}>; rel=\"next\"\r\n");
            }
            reply(&json!(items), &link)
        }
    }

    fn reply(body: &Value, headers: &str) -> String {
        let body = body.to_string();
        let date = Utc::now().to_rfc2822().replace("+0000", "GMT");
        format!(
            "HTTP/1.1 200 OK\r\nDate: {date}\r\n{headers}Content-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        )
    }

    fn ago(seconds: i64) -> String {
        timestamp(Utc::now().timestamp() - seconds)
    }

    fn project(id: i64) -> Value {
        json!({
            "id": id, "name": format!("App {id}"), "path_with_namespace": format!("acme/app{id}"),
            "web_url": format!("https://git.example.com/acme/app{id}"),
            "archived": false, "last_activity_at": ago(DAY), "updated_at": ago(DAY),
        })
    }

    fn work(id: i64, title: &str, sigil: char) -> Value {
        json!({
            "id": id, "iid": id, "project_id": 1, "title": title, "state": "opened",
            "web_url": format!("https://git.example.com/acme/app1/-/issues/{id}"),
            "references": { "full": format!("acme/app1{sigil}{id}") },
            "labels": ["bug"], "updated_at": ago(DAY),
            "author": { "id": 7, "name": "Robin Example" },
            "assignees": [{ "id": 8, "name": "Sam Example" }],
        })
    }

    fn data() -> Data {
        Data::load(Store::in_memory()).unwrap()
    }

    fn run(data: &Data, base: &Url, full: bool) -> Result<()> {
        let client = Client::new(base, "secret", || false).without_backoff();
        sync(data, &client, full, &|| ())
    }

    fn count(data: &Data) -> usize {
        let count = data.index.read().unwrap().len();
        assert_eq!(
            count,
            data.store().items().unwrap().len(),
            "disk and memory differ"
        );
        count
    }

    fn example() -> Fake {
        Fake {
            user: 7,
            projects: (1..=5).map(project).collect(),
            groups: vec![json!({
                "id": 1, "name": "Acme", "full_path": "acme",
                "web_url": "https://git.example.com/groups/acme",
            })],
            issues: (1..=3).map(|id| work(id, "Crash", '#')).collect(),
            merge_requests: vec![work(1, "Fix crash", '!')],
            events: vec![json!({ "project_id": 2, "created_at": ago(DAY) })],
            ..Fake::default()
        }
    }

    #[test]
    fn full_sync_reads_every_page() {
        let (base, _) = serve(example());
        let data = data();
        run(&data, &base, false).unwrap();
        assert_eq!(count(&data), 10);
        let index = data.index.read().unwrap();
        let issue = index.get((Kind::Issue, 1)).unwrap();
        assert_eq!(issue.namespace, "acme/app1");
        assert_eq!(issue.web_path, "/acme/app1/-/issues/1");
        assert_eq!(issue.people, ["Robin Example", "Sam Example"]);
        assert!(issue.mine && !issue.assigned_to_me);
        // Activity makes project 2 rank first.
        assert_eq!(index.search("app")[0].id, 2);
    }

    #[test]
    fn incremental_sync_takes_changes_and_keeps_the_rest() {
        let (base, fake) = serve(example());
        let data = data();
        run(&data, &base, false).unwrap();
        {
            let mut fake = fake.lock().unwrap();
            fake.issues.remove(2);
            fake.issues[0]["title"] = json!("Renamed");
            fake.issues[0]["updated_at"] = json!(ago(0));
            fake.requests.clear();
        }
        run(&data, &base, false).unwrap();
        assert_eq!(count(&data), 10);
        assert_eq!(data.index.read().unwrap().search("renamed").len(), 1);
        let requests = &fake.lock().unwrap().requests;
        for path in ["/projects?per", "/issues?", "/merge_requests?"] {
            let request = requests.iter().find(|r| r.contains(path)).unwrap();
            assert!(request.contains("updated_after="), "{request}");
        }
    }

    #[test]
    fn full_sync_drops_what_is_gone_weekly_or_on_request() {
        let (base, fake) = serve(example());
        let data = data();
        run(&data, &base, false).unwrap();
        fake.lock().unwrap().issues.remove(0);
        run(&data, &base, true).unwrap();
        assert_eq!(count(&data), 9);

        fake.lock().unwrap().issues.remove(0);
        let last_week = Utc::now().timestamp() - FULL_SYNC_EVERY;
        data.store().set_meta("full_sync_at", last_week).unwrap();
        run(&data, &base, false).unwrap();
        assert_eq!(count(&data), 8);
    }

    #[test]
    fn interrupted_full_sync_drops_nothing_and_starts_over() {
        let (base, fake) = serve(example());
        let data = data();
        run(&data, &base, false).unwrap();
        fake.lock().unwrap().issues.clear();
        let requests = std::cell::Cell::new(0);
        let client = Client::new(&base, "secret", || {
            requests.set(requests.get() + 1);
            requests.get() > 5
        });
        let result = sync(&data, &client, true, &|| ());
        assert!(matches!(
            result,
            Err(Error::GitLab(gitlab::Error::Cancelled))
        ));
        assert_eq!(count(&data), 10);
    }

    #[test]
    fn retries_temporary_errors_but_not_a_bad_token() {
        let mut fake = example();
        fake.failures = vec![429, 503];
        let (base, fake) = serve(fake);
        let data = data();
        run(&data, &base, false).unwrap();
        fake.lock().unwrap().failures = vec![401];
        let error = run(&data, &base, false).unwrap_err();
        assert!(matches!(error, Error::GitLab(gitlab::Error::Unauthorized)));
        assert_eq!(count(&data), 10);
    }

    #[test]
    fn redirects_are_not_followed() {
        let mut fake = example();
        fake.failures = vec![302];
        let (base, fake) = serve(fake);
        let client = Client::new(&base, "secret", || false);
        assert_eq!(client.check(), Err(gitlab::Error::Status(302)));
        assert_eq!(fake.lock().unwrap().requests.len(), 1);
    }

    #[test]
    fn another_user_or_gitlab_starts_from_nothing() {
        let (base, fake) = serve(example());
        let data = data();
        data.claim_for(&base).unwrap();
        run(&data, &base, false).unwrap();
        data.pick((Kind::Issue, 1)).unwrap();
        {
            let mut fake = fake.lock().unwrap();
            fake.user = 8;
            fake.issues.clear();
        }
        run(&data, &base, false).unwrap();
        assert_eq!(count(&data), 7);
        assert!(data.store().picks().unwrap().is_empty());

        data.claim_for(&base).unwrap();
        assert_eq!(count(&data), 7);
        data.claim_for(&Url::parse("https://other.example/").unwrap())
            .unwrap();
        assert_eq!(count(&data), 0);
    }
}
