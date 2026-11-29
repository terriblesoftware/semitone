//! Browsing queries: the catalog filtered and sorted as the viewer asks,
//! and who listens to an entry.

use semitone_domain::{
    PersonId, UserId, WorkId,
    account::User,
    explore::{BrowseEntry, BrowseKind, BrowseQuery, Heard, Listener, PAGE_SIZE, TagFacet},
    tag::TagName,
};
use sqlx::PgExecutor;

use crate::{
    DbError,
    convert::listening_time,
    enums::{DbProfileVisibility, DbRole, DbTagKind},
    users::UserRecord,
};

fn heard(query: &BrowseQuery) -> Option<bool> {
    match query.heard() {
        Heard::Any => None,
        Heard::Heard => Some(true),
        Heard::NotYet => Some(false),
    }
}

/// A result row before conversion: id, title, credits, everyone's and
/// the viewer's milliseconds.
type Row = (i64, String, Vec<String>, i64, i64);

/// The bind values every browse query shares.
struct Binds {
    viewer: Option<i64>,
    tags: Vec<String>,
    heard: Option<bool>,
    sort: &'static str,
    limit: i64,
    offset: i64,
}

/// One page of entries matching `query`, plus whether more follow.
pub async fn page(
    executor: impl PgExecutor<'_>,
    query: &BrowseQuery,
    viewer: Option<UserId>,
) -> Result<(Vec<BrowseEntry>, bool), DbError> {
    let binds = Binds {
        viewer: viewer.map(UserId::get),
        tags: query.tags().iter().map(|t| t.as_str().to_owned()).collect(),
        heard: heard(query),
        sort: query.sort().as_str(),
        // One extra row tells whether another page follows.
        limit: i64::from(PAGE_SIZE) + 1,
        offset: i64::from(query.page()) * i64::from(PAGE_SIZE),
    };
    let rows = match query.kind() {
        BrowseKind::Works => works(executor, &binds, query.composer()).await?,
        BrowseKind::Artists => artists(executor, &binds).await?,
    };
    let more = rows.len() > usize::from(PAGE_SIZE);
    let entries = rows
        .into_iter()
        .take(usize::from(PAGE_SIZE))
        .map(|(id, title, credits, everyone, mine)| {
            Ok(BrowseEntry {
                id,
                title,
                credits,
                everyone: listening_time(everyone, "browse.everyone")?,
                mine: listening_time(mine, "browse.mine")?,
            })
        })
        .collect::<Result<_, DbError>>()?;
    Ok((entries, more))
}

async fn works(
    executor: impl PgExecutor<'_>,
    b: &Binds,
    composer: Option<PersonId>,
) -> Result<Vec<Row>, DbError> {
    Ok(sqlx::query!(
            r#"
            SELECT w.id, w.title::text AS "title!",
                   array(SELECT p.name::text FROM work_credits c JOIN persons p ON p.id = c.person_id
                         WHERE c.work_id = w.id AND c.role = 'composer' ORDER BY c.ordinal, p.id) AS "credits!",
                   coalesce(wt.played, 0)::bigint AS "everyone!",
                   coalesce(mine.played, 0)::bigint AS "mine!"
            FROM works w
            LEFT JOIN work_totals wt ON wt.work_id = w.id
            LEFT JOIN LATERAL (
                SELECT sum(l.played) AS played
                FROM work_ancestors a
                JOIN recordings r ON r.work_id = a.work_id
                JOIN source_tracks st ON st.recording_id = r.id
                JOIN listens l ON l.source_track_id = st.id
                WHERE a.ancestor_id = w.id AND l.user_id = $1
            ) mine ON $1::bigint IS NOT NULL
            WHERE w.merged_into IS NULL AND w.parent_id IS NULL
              AND ($2::bigint IS NULL OR EXISTS (
                  SELECT 1 FROM work_credits c WHERE c.work_id = w.id AND c.person_id = $2 AND c.role = 'composer'))
              AND cardinality($3::text[]) = (
                  SELECT count(*) FROM tag_scores s JOIN tags t ON t.id = s.tag_id
                  WHERE s.work_id = w.id AND s.score > 0 AND t.name = ANY($3))
              AND ($4::bool IS NULL OR (coalesce(mine.played, 0) > 0) = $4)
            ORDER BY CASE WHEN $5 = 'title' THEN lower(w.title) END,
                     CASE WHEN $5 = 'everyone' THEN coalesce(wt.played, 0) END DESC,
                     CASE WHEN $5 = 'mine' THEN coalesce(mine.played, 0) END DESC,
                     lower(w.title), w.id
            LIMIT $6 OFFSET $7
            "#,
            b.viewer,
            composer.map(PersonId::get),
            &b.tags,
            b.heard,
            b.sort,
            b.limit,
            b.offset,
        )
        .fetch_all(executor)
        .await?
        .into_iter()
        .map(|r| (r.id, r.title, r.credits, r.everyone, r.mine))
        .collect())
}

async fn artists(executor: impl PgExecutor<'_>, b: &Binds) -> Result<Vec<Row>, DbError> {
    Ok(sqlx::query!(
        r#"
            SELECT p.id, p.name::text AS "title!",
                   coalesce(pt.played, 0)::bigint AS "everyone!",
                   coalesce(mine.played, 0)::bigint AS "mine!"
            FROM persons p
            LEFT JOIN person_totals pt ON pt.person_id = p.id
            LEFT JOIN LATERAL (
                SELECT sum(l.played) AS played
                FROM recording_headliners h
                JOIN source_tracks st ON st.recording_id = h.recording_id
                JOIN listens l ON l.source_track_id = st.id
                WHERE h.person_id = p.id AND l.user_id = $1
            ) mine ON $1::bigint IS NOT NULL
            WHERE p.merged_into IS NULL
              AND cardinality($2::text[]) = (
                  SELECT count(*) FROM tag_scores s JOIN tags t ON t.id = s.tag_id
                  WHERE s.person_id = p.id AND s.score > 0 AND t.name = ANY($2))
              AND ($3::bool IS NULL OR (coalesce(mine.played, 0) > 0) = $3)
            ORDER BY CASE WHEN $4 = 'title' THEN lower(p.name) END,
                     CASE WHEN $4 = 'everyone' THEN coalesce(pt.played, 0) END DESC,
                     CASE WHEN $4 = 'mine' THEN coalesce(mine.played, 0) END DESC,
                     lower(p.name), p.id
            LIMIT $5 OFFSET $6
            "#,
        b.viewer,
        &b.tags,
        b.heard,
        b.sort,
        b.limit,
        b.offset,
    )
    .fetch_all(executor)
    .await?
    .into_iter()
    .map(|r| (r.id, r.title, Vec::new(), r.everyone, r.mine))
    .collect())
}

/// Tags that apply to at least one entry of `kind`, most used first.
pub async fn facets(
    executor: impl PgExecutor<'_>,
    kind: BrowseKind,
) -> Result<Vec<TagFacet>, DbError> {
    sqlx::query!(
        r#"
        SELECT t.name::text AS "name!", t.kind AS "kind!: DbTagKind", count(*) AS "count!"
        FROM tag_scores s JOIN tags t ON t.id = s.tag_id
        WHERE s.score > 0
          AND CASE WHEN $1 THEN s.work_id IN (SELECT id FROM works WHERE parent_id IS NULL AND merged_into IS NULL)
                   ELSE s.person_id IN (SELECT id FROM persons WHERE merged_into IS NULL) END
        GROUP BY t.id
        ORDER BY 3 DESC, t.name
        LIMIT 100
        "#,
        kind == BrowseKind::Works,
    )
    .fetch_all(executor)
    .await?
    .into_iter()
    .map(|r| {
        Ok(TagFacet {
            name: TagName::parse(&r.name).map_err(DbError::corrupt("tag.name"))?,
            kind: r.kind.into(),
            count: u64::try_from(r.count).map_err(DbError::corrupt("facet.count"))?,
        })
    })
    .collect()
}

/// A person's name, for labelling a composer filter.
pub async fn person_name(
    executor: impl PgExecutor<'_>,
    person: PersonId,
) -> Result<Option<String>, DbError> {
    Ok(sqlx::query_scalar!(
        r#"SELECT name::text AS "name!" FROM persons WHERE id = $1"#,
        person.get()
    )
    .fetch_optional(executor)
    .await?)
}

/// What is listened to: a work (with its movements) or a person (as
/// headliner).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ListenedTo {
    Work(WorkId),
    Person(PersonId),
}

/// The sharing accounts (active, not private) that listened most to
/// `target`. Members-only profiles are included; the caller filters by
/// what the viewer may see.
pub async fn listeners(
    executor: impl PgExecutor<'_>,
    target: ListenedTo,
    limit: u16,
) -> Result<Vec<Listener>, DbError> {
    let (work, person) = match target {
        ListenedTo::Work(id) => (Some(id.get()), None),
        ListenedTo::Person(id) => (None, Some(id.get())),
    };
    let rows = sqlx::query!(
        r#"
        WITH heard AS (
            SELECT l.user_id, sum(l.played)::bigint AS played
            FROM listens l
            JOIN source_tracks st ON st.id = l.source_track_id
            WHERE l.user_id IN (SELECT id FROM sharing_users)
              AND ( ($1::bigint IS NOT NULL AND st.recording_id IN (
                        SELECT r.id FROM work_ancestors a JOIN recordings r ON r.work_id = a.work_id
                        WHERE a.ancestor_id = $1))
                 OR ($2::bigint IS NOT NULL AND st.recording_id IN (
                        SELECT recording_id FROM recording_headliners WHERE person_id = $2)) )
            GROUP BY l.user_id
            ORDER BY played DESC, l.user_id
            LIMIT $3
        )
        SELECT u.id, u.username, u.email, u.display_name, u.role AS "role: DbRole",
               u.disabled_at, u.created_at, u.time_zone,
               u.profile_visibility AS "profile_visibility: DbProfileVisibility",
               h.played AS "played!"
        FROM heard h JOIN users u ON u.id = h.user_id
        ORDER BY h.played DESC, u.id
        "#,
        work,
        person,
        i64::from(limit),
    )
    .fetch_all(executor)
    .await?;
    rows.into_iter()
        .map(|r| {
            let user = User::try_from(UserRecord {
                id: r.id,
                username: r.username,
                email: r.email,
                display_name: r.display_name,
                role: r.role,
                disabled_at: r.disabled_at,
                created_at: r.created_at,
                time_zone: r.time_zone,
                profile_visibility: r.profile_visibility,
            })?;
            Ok(Listener {
                user,
                time: listening_time(r.played, "listener.played")?,
            })
        })
        .collect()
}
