//! Cached remote state: PR and work item snapshots, detail panes, remote search hits.
//! Owned by stream S1.

use pabrica_core::{
    EntityRef, PrDetail, PrRef, PrSnapshot, PrState, RemoteHit, RemoteState, SearchKind, Timestamp,
    WorkItemDetail, WorkItemRef, WorkItemSnapshot,
};
use rusqlite::Connection;

use crate::search::{Doc, index};
use crate::sqlite::{ms, query_all, query_one, to_json};
use crate::{Store, StoreError};

const DETAIL_PR: &str = "pr";
const DETAIL_WORK_ITEM: &str = "work_item";
const DETAIL_HIT: &str = "hit";

impl Store {
    /// The poller's last view of a PR, which it diffs the next poll against.
    pub fn put_pr_snapshot(&self, s: &PrSnapshot) -> Result<(), StoreError> {
        self.write(|tx| {
            tx.execute(
                "INSERT INTO pr_snapshots(key, updated_at, data) VALUES (?1, ?2, ?3)
                 ON CONFLICT(key) DO UPDATE SET updated_at = excluded.updated_at, data = excluded.data",
                (s.pr.to_string(), ms(s.updated_at), to_json(s)?),
            )?;
            reindex_pr(tx, &s.pr)
        })
    }

    pub fn pr_snapshot(&self, pr: &PrRef) -> Result<Option<PrSnapshot>, StoreError> {
        self.read(|c| {
            query_one(
                c,
                "SELECT data FROM pr_snapshots WHERE key = ?1",
                [pr.to_string()],
            )
        })
    }

    pub fn pr_snapshots(&self) -> Result<Vec<PrSnapshot>, StoreError> {
        self.read(|c| query_all(c, "SELECT data FROM pr_snapshots ORDER BY key", []))
    }

    pub fn put_work_item_snapshot(&self, s: &WorkItemSnapshot) -> Result<(), StoreError> {
        self.write(|tx| {
            tx.execute(
                "INSERT INTO work_item_snapshots(key, rev, updated_at, data) VALUES (?1, ?2, ?3, ?4)
                 ON CONFLICT(key) DO UPDATE SET rev = excluded.rev,
                   updated_at = excluded.updated_at, data = excluded.data",
                (s.wi.to_string(), s.rev, ms(s.updated_at), to_json(s)?),
            )?;
            reindex_work_item(tx, &s.wi)
        })
    }

    pub fn work_item_snapshot(
        &self,
        wi: &WorkItemRef,
    ) -> Result<Option<WorkItemSnapshot>, StoreError> {
        self.read(|c| {
            query_one(
                c,
                "SELECT data FROM work_item_snapshots WHERE key = ?1",
                [wi.to_string()],
            )
        })
    }

    pub fn work_item_snapshots(&self) -> Result<Vec<WorkItemSnapshot>, StoreError> {
        self.read(|c| query_all(c, "SELECT data FROM work_item_snapshots ORDER BY key", []))
    }

    /// The PR pane, cached so it opens instantly. Its body is indexed for search.
    pub fn put_pr_detail(&self, d: &PrDetail, fetched_at: Timestamp) -> Result<(), StoreError> {
        let key = d.snapshot.pr.to_string();
        self.write(|tx| {
            put_detail(tx, &key, DETAIL_PR, fetched_at, &to_json(d)?)?;
            reindex_pr(tx, &d.snapshot.pr)
        })
    }

    pub fn pr_detail(&self, pr: &PrRef) -> Result<Option<PrDetail>, StoreError> {
        self.read(|c| get_detail(c, &pr.to_string(), DETAIL_PR))
    }

    pub fn put_work_item_detail(
        &self,
        d: &WorkItemDetail,
        fetched_at: Timestamp,
    ) -> Result<(), StoreError> {
        let key = d.snapshot.wi.to_string();
        self.write(|tx| {
            put_detail(tx, &key, DETAIL_WORK_ITEM, fetched_at, &to_json(d)?)?;
            reindex_work_item(tx, &d.snapshot.wi)
        })
    }

    pub fn work_item_detail(&self, wi: &WorkItemRef) -> Result<Option<WorkItemDetail>, StoreError> {
        self.read(|c| get_detail(c, &wi.to_string(), DETAIL_WORK_ITEM))
    }

    /// Keeps a provider search hit, so the next local search finds it.
    pub fn put_remote_hit(&self, hit: &RemoteHit, fetched_at: Timestamp) -> Result<(), StoreError> {
        self.write(|tx| {
            put_detail(
                tx,
                &hit.target.key(),
                DETAIL_HIT,
                fetched_at,
                &to_json(hit)?,
            )?;
            match &hit.target {
                EntityRef::Pr(pr) => reindex_pr(tx, pr),
                EntityRef::WorkItem(wi) => reindex_work_item(tx, wi),
                _ => Ok(()),
            }
        })
    }

    pub fn remote_hit(&self, target: &EntityRef) -> Result<Option<RemoteHit>, StoreError> {
        self.read(|c| get_detail(c, &target.key(), DETAIL_HIT))
    }
}

fn put_detail(
    c: &Connection,
    key: &str,
    kind: &str,
    at: Timestamp,
    json: &str,
) -> Result<(), StoreError> {
    c.prepare_cached(
        "INSERT INTO remote_details(key, kind, fetched_at, data) VALUES (?1, ?2, ?3, ?4)
         ON CONFLICT(key, kind) DO UPDATE SET fetched_at = excluded.fetched_at, data = excluded.data",
    )?
    .execute((key, kind, ms(at), json))?;
    Ok(())
}

fn get_detail<T: serde::de::DeserializeOwned>(
    c: &Connection,
    key: &str,
    kind: &str,
) -> Result<Option<T>, StoreError> {
    query_one(
        c,
        "SELECT data FROM remote_details WHERE key = ?1 AND kind = ?2",
        (key, kind),
    )
}

/// Rebuilds a PR's search line from the best of snapshot, detail and remote hit.
fn reindex_pr(c: &Connection, pr: &PrRef) -> Result<(), StoreError> {
    let key = pr.to_string();
    let snap: Option<PrSnapshot> =
        query_one(c, "SELECT data FROM pr_snapshots WHERE key = ?1", [&key])?;
    let detail: Option<PrDetail> = get_detail(c, &key, DETAIL_PR)?;
    let hit: Option<RemoteHit> = get_detail(c, &key, DETAIL_HIT)?;
    let snap = snap.or_else(|| detail.as_ref().map(|d| d.snapshot.clone()));
    let Some(title) = snap
        .as_ref()
        .map(|s| s.title.clone())
        .or_else(|| hit.as_ref().map(|h| h.title.clone()))
    else {
        return Ok(());
    };
    let open = match (&snap, &hit) {
        (Some(s), _) => s.state == PrState::Open,
        (None, Some(h)) => !matches!(h.state, Some(RemoteState::Merged | RemoteState::Closed)),
        (None, None) => true,
    };
    let body = format!(
        "{} {} {}",
        pr.repo,
        pr.number,
        detail.as_ref().map_or("", |d| d.body_md.as_str())
    );
    index(
        c,
        &Doc {
            kind: SearchKind::Pr,
            key: &key,
            target: EntityRef::Pr(pr.clone()),
            title: &title,
            body: &body,
            open,
        },
    )
}

fn reindex_work_item(c: &Connection, wi: &WorkItemRef) -> Result<(), StoreError> {
    let key = wi.to_string();
    let snap: Option<WorkItemSnapshot> = query_one(
        c,
        "SELECT data FROM work_item_snapshots WHERE key = ?1",
        [&key],
    )?;
    let detail: Option<WorkItemDetail> = get_detail(c, &key, DETAIL_WORK_ITEM)?;
    let hit: Option<RemoteHit> = get_detail(c, &key, DETAIL_HIT)?;
    let snap = snap.or_else(|| detail.as_ref().map(|d| d.snapshot.clone()));
    let (title, state) = match (&snap, &hit) {
        (Some(s), _) => (s.title.clone(), format!("{} {}", s.kind, s.state)),
        (None, Some(h)) => (h.title.clone(), h.subtitle.clone().unwrap_or_default()),
        (None, None) => return Ok(()),
    };
    let open = snap.as_ref().is_none_or(|s| {
        !matches!(
            s.state.to_ascii_lowercase().as_str(),
            "closed" | "done" | "removed" | "resolved"
        )
    });
    let body = format!(
        "{} {} {} {} {}",
        wi.project,
        wi.id,
        state,
        detail.as_ref().map_or("", |d| d.description_md.as_str()),
        detail.as_ref().map_or("", |d| d.repro_md.as_str())
    );
    index(
        c,
        &Doc {
            kind: SearchKind::WorkItem,
            key: &key,
            target: EntityRef::WorkItem(wi.clone()),
            title: &title,
            body: &body,
            open,
        },
    )
}
