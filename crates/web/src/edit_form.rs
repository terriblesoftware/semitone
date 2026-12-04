//! Parsing catalog edit forms into typed [`CatalogEdit`]s.
//!
//! Every edit form posts an `op`, the entity, the new value, and the value
//! the editor *saw* as `from`. That makes the compare-and-set check exactly
//! "is it still what I was looking at?", so concurrent wiki edits cannot
//! silently overwrite each other.
//!
//! References to other entities accept either an id (`12`) or a pasted page
//! URL (`https://…/artist/12`), which is how editors find them.

use std::{collections::HashMap, str::FromStr};

use semitone_domain::{
    PerformanceId, PersonId, RecordingId, SourceTrackId, WorkId,
    catalog::{
        CatalogNumber, Headline, PerformanceRole, PersonName, Placement, Position, Title, WorkRole,
    },
    edit::{CatalogEdit, EditReason, EntityRef, MergeTarget},
};

use crate::redirect::LocalPath;

/// A parsed edit form.
#[derive(Debug)]
pub(crate) struct EditForm {
    pub(crate) edit: CatalogEdit,
    pub(crate) reason: Option<EditReason>,
}

/// Why a form could not be understood. The message is shown to the user.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Invalid(pub(crate) String);

type Fields = HashMap<String, String>;

pub(crate) fn parse(fields: &Fields) -> Result<EditForm, Invalid> {
    let form = Form(fields);
    let edit = match form.text("op")? {
        "rename_person" => CatalogEdit::RenamePerson {
            person: form.person("person")?,
            from: form.parsed("from", PersonName::parse)?,
            to: form.parsed("to", PersonName::parse)?,
        },
        "rename_work" => CatalogEdit::RenameWork {
            work: form.work("work")?,
            from: form.parsed("from", Title::parse)?,
            to: form.parsed("to", Title::parse)?,
        },
        "set_catalog_number" => CatalogEdit::SetCatalogNumber {
            work: form.work("work")?,
            from: form.optional("from", CatalogNumber::parse)?,
            to: form.optional("to", CatalogNumber::parse)?,
        },
        "set_headline" => CatalogEdit::SetHeadline {
            work: form.work("work")?,
            from: form.choice::<Headline>("from")?,
            to: form.choice::<Headline>("to")?,
        },
        "set_placement" => CatalogEdit::SetPlacement {
            work: form.work("work")?,
            from: form.placement("from_parent", "from_position")?,
            to: form.placement("to_parent", "to_position")?,
        },
        op @ ("add_work_credit" | "remove_work_credit") => CatalogEdit::SetWorkCredit {
            work: form.work("work")?,
            person: form.person("person")?,
            role: form.choice::<WorkRole>("role")?,
            present: op == "add_work_credit",
        },
        "rename_recording" => CatalogEdit::RenameRecording {
            recording: form.recording("recording")?,
            from: form.parsed("from", Title::parse)?,
            to: form.parsed("to", Title::parse)?,
        },
        "rename_performance" => CatalogEdit::RenamePerformance {
            performance: form
                .performance("performance")?
                .ok_or_else(|| missing("performance"))?,
            from: form.parsed("from", Title::parse)?,
            to: form.parsed("to", Title::parse)?,
        },
        "set_performance" => CatalogEdit::SetPerformance {
            recording: form.recording("recording")?,
            from: form.performance("from")?,
            to: form.performance("to")?,
        },
        "match_source_track" => CatalogEdit::MatchSourceTrack {
            track: form
                .text("track")?
                .parse::<i64>()
                .map(SourceTrackId::from_raw)
                .map_err(|_| missing("track"))?,
            from: form
                .reference("from", "recording")?
                .map(RecordingId::from_raw),
            to: form
                .reference("to", "recording")?
                .map(RecordingId::from_raw),
        },
        "move_recording" => CatalogEdit::MoveRecording {
            recording: form.recording("recording")?,
            from: form.work("from")?,
            to: form.work("to")?,
        },
        op @ ("add_recording_credit" | "remove_recording_credit") => {
            CatalogEdit::SetRecordingCredit {
                recording: form.recording("recording")?,
                person: form.person("person")?,
                role: form.choice::<PerformanceRole>("role")?,
                present: op == "add_recording_credit",
            }
        }
        op @ ("lock" | "unlock") => CatalogEdit::SetLocked {
            entity: form.entity()?,
            locked: op == "lock",
        },
        "merge" => CatalogEdit::Merge(merge_target(fields)?),
        other => return Err(Invalid(format!("Unknown edit “{other}”."))),
    };
    Ok(EditForm {
        edit,
        reason: reason(fields)?,
    })
}

/// The `kind`, `from` and `into` fields of a merge (or merge proposal).
pub(crate) fn merge_target(fields: &Fields) -> Result<MergeTarget, Invalid> {
    let form = Form(fields);
    Ok(match form.text("kind")? {
        "person" => MergeTarget::Persons {
            from: form.person("from")?,
            into: form.person("into")?,
        },
        "work" => MergeTarget::Works {
            from: form.work("from")?,
            into: form.work("into")?,
        },
        "recording" => MergeTarget::Recordings {
            from: form.recording("from")?,
            into: form.recording("into")?,
        },
        other => return Err(Invalid(format!("“{other}” cannot be merged."))),
    })
}

/// A parsed work-creation form: a new work, or (with a placement) a
/// movement of another.
#[derive(Debug)]
pub(crate) struct NewWork {
    pub(crate) title: Title,
    pub(crate) headline: Headline,
    pub(crate) placement: Option<Placement>,
    pub(crate) reason: Option<EditReason>,
}

pub(crate) fn new_work(fields: &Fields) -> Result<NewWork, Invalid> {
    let form = Form(fields);
    Ok(NewWork {
        title: form.parsed("title", Title::parse)?,
        headline: form
            .optional("headline", |h: &str| {
                h.parse::<Headline>().map_err(|_| "unknown headline")
            })?
            .unwrap_or_default(),
        placement: form.placement("parent", "position")?,
        reason: reason(fields)?,
    })
}

/// A parsed performance-creation form.
#[derive(Debug)]
pub(crate) struct NewPerformance {
    pub(crate) work: WorkId,
    pub(crate) title: Title,
    pub(crate) reason: Option<EditReason>,
}

pub(crate) fn new_performance(fields: &Fields) -> Result<NewPerformance, Invalid> {
    let form = Form(fields);
    Ok(NewPerformance {
        work: form.work("work")?,
        title: form.parsed("title", Title::parse)?,
        reason: reason(fields)?,
    })
}

/// The `return_to` field, if it is a safe local path.
pub(crate) fn return_to(fields: &Fields) -> LocalPath {
    fields
        .get("return_to")
        .and_then(|path| LocalPath::parse(path))
        .unwrap_or_else(LocalPath::root)
}

/// The optional `reason` field.
pub(crate) fn reason(fields: &Fields) -> Result<Option<EditReason>, Invalid> {
    EditReason::parse(fields.get("reason").map_or("", String::as_str))
        .map_err(|e| Invalid(crate::format::sentence(&e.to_string())))
}

fn missing(field: &str) -> Invalid {
    Invalid(format!("The “{field}” field is required."))
}

struct Form<'a>(&'a Fields);

impl Form<'_> {
    fn text(&self, name: &str) -> Result<&str, Invalid> {
        self.0
            .get(name)
            .map(|v| v.trim())
            .filter(|v| !v.is_empty())
            .ok_or_else(|| missing(name))
    }

    fn parsed<T, E: std::fmt::Display>(
        &self,
        name: &str,
        parse: impl Fn(&str) -> Result<T, E>,
    ) -> Result<T, Invalid> {
        parse(self.text(name)?).map_err(|e| Invalid(crate::format::sentence(&e.to_string())))
    }

    /// A field that may be left blank (meaning "none").
    fn optional<T, E: std::fmt::Display>(
        &self,
        name: &str,
        parse: impl Fn(&str) -> Result<T, E>,
    ) -> Result<Option<T>, Invalid> {
        match self.0.get(name).map(|v| v.trim()).filter(|v| !v.is_empty()) {
            None => Ok(None),
            Some(value) => parse(value)
                .map(Some)
                .map_err(|e| Invalid(crate::format::sentence(&e.to_string()))),
        }
    }

    fn choice<T: FromStr>(&self, name: &str) -> Result<T, Invalid> {
        self.text(name)?
            .parse()
            .map_err(|_| Invalid(format!("Unknown value for “{name}”.")))
    }

    /// An id, or a page URL whose path ends in `/{kind}/{id}`. Blank → None.
    /// An id from field `name`, or (when a picker's choice is absent) a
    /// page link or id typed into its search box, `<name>_query`.
    fn reference(&self, name: &str, kind: &str) -> Result<Option<i64>, Invalid> {
        let present = |key: &str| self.0.get(key).map(|v| v.trim()).filter(|v| !v.is_empty());
        let query = format!("{name}_query");
        let (value, typed) = match (present(name), present(&query)) {
            (Some(value), _) => (value, false),
            (None, Some(value)) => (value, true),
            (None, None) => return Ok(None),
        };
        reference_id(value, kind).map(Some).ok_or_else(|| {
            Invalid(if typed {
                format!("Choose one of the suggestions for “{value}”, or paste a {kind} page link.")
            } else {
                format!("“{value}” is not a {kind} id or {kind} page link.")
            })
        })
    }

    fn work(&self, name: &str) -> Result<WorkId, Invalid> {
        self.reference(name, "work")?
            .map(WorkId::from_raw)
            .ok_or_else(|| missing(name))
    }

    fn recording(&self, name: &str) -> Result<RecordingId, Invalid> {
        self.reference(name, "recording")?
            .map(RecordingId::from_raw)
            .ok_or_else(|| missing(name))
    }

    fn person(&self, name: &str) -> Result<PersonId, Invalid> {
        self.reference(name, "artist")?
            .map(PersonId::from_raw)
            .ok_or_else(|| missing(name))
    }

    /// A performance id or link; blank means none.
    fn performance(&self, name: &str) -> Result<Option<PerformanceId>, Invalid> {
        Ok(self
            .reference(name, "performance")?
            .map(PerformanceId::from_raw))
    }

    fn placement(&self, parent: &str, position: &str) -> Result<Option<Placement>, Invalid> {
        let Some(parent) = self.reference(parent, "work")?.map(WorkId::from_raw) else {
            return Ok(None);
        };
        let position = self
            .optional(position, |p: &str| {
                p.parse::<u16>().map_err(|_| "a position must be a number")
            })?
            .map_or(Ok(Position::FIRST), Position::new)
            .map_err(|e| Invalid(crate::format::sentence(&e.to_string())))?;
        Ok(Some(Placement { parent, position }))
    }

    fn entity(&self) -> Result<EntityRef, Invalid> {
        let id = self.text("id")?.parse::<i64>().map_err(|_| missing("id"))?;
        Ok(match self.text("kind")? {
            "person" => EntityRef::Person(PersonId::from_raw(id)),
            "work" => EntityRef::Work(WorkId::from_raw(id)),
            "recording" => EntityRef::Recording(RecordingId::from_raw(id)),
            other => return Err(Invalid(format!("“{other}” cannot be locked."))),
        })
    }
}

/// `12`, `/work/12` or `https://host/work/12?x` → 12 (for kind `work`).
fn reference_id(value: &str, kind: &str) -> Option<i64> {
    let id = if let Ok(id) = value.parse::<i64>() {
        id
    } else {
        let marker = format!("/{kind}/");
        let after = &value[value.rfind(&marker)? + marker.len()..];
        after.split(['/', '?', '#']).next()?.parse().ok()?
    };
    (id > 0).then_some(id)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fields(pairs: &[(&str, &str)]) -> Fields {
        pairs
            .iter()
            .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
            .collect()
    }

    #[test]
    fn references_accept_ids_and_links() {
        assert_eq!(reference_id("12", "work"), Some(12));
        assert_eq!(
            reference_id("https://music.example.org/work/12?tab=x", "work"),
            Some(12)
        );
        assert_eq!(reference_id("/artist/7/history", "artist"), Some(7));
        assert_eq!(reference_id("/artist/7", "work"), None);
        assert_eq!(reference_id("-3", "work"), None);
    }

    #[test]
    fn parses_edits_with_the_state_the_editor_saw() {
        let submitted = fields(&[
            ("op", "rename_work"),
            ("work", "4"),
            ("from", "Aria"),
            ("to", " Aria da capo "),
            ("return_to", "/work/4"),
        ]);
        let form = parse(&submitted).unwrap();
        assert_eq!(
            form.edit,
            CatalogEdit::RenameWork {
                work: WorkId::from_raw(4),
                from: Title::parse("Aria").unwrap(),
                to: Title::parse("Aria da capo").unwrap(),
            }
        );
        assert_eq!(return_to(&submitted).as_str(), "/work/4");
    }

    #[test]
    fn placements_default_to_the_first_position() {
        let form = parse(&fields(&[
            ("op", "set_placement"),
            ("work", "2"),
            ("to_parent", "/work/1"),
        ]))
        .unwrap();
        let CatalogEdit::SetPlacement {
            from: None,
            to: Some(to),
            ..
        } = form.edit
        else {
            panic!("{form:?}")
        };
        assert_eq!(
            (to.parent, to.position),
            (WorkId::from_raw(1), Position::FIRST)
        );
    }

    #[test]
    fn new_works_and_movements() {
        let work = new_work(&fields(&[("title", " Winterreise ")])).unwrap();
        assert_eq!(
            (work.title.as_str(), work.headline, work.placement),
            ("Winterreise", Headline::default(), None)
        );
        let movement = new_work(&fields(&[
            ("title", "Gute Nacht"),
            ("parent", "/work/7"),
            ("position", "1"),
            ("headline", "composer"),
        ]))
        .unwrap();
        assert_eq!(movement.placement.unwrap().parent, WorkId::from_raw(7));
        assert_eq!(movement.headline, Headline::Composer);
        assert!(new_work(&fields(&[("title", "")])).is_err());
        assert!(
            new_work(&fields(&[
                ("title", "x"),
                ("parent", "7"),
                ("position", "zero")
            ]))
            .is_err()
        );
    }

    #[test]
    fn source_tracks_are_matched_by_recording_link() {
        let fields = fields(&[
            ("op", "match_source_track"),
            ("track", "3"),
            ("from", "8"),
            ("to", "https://x/recording/9"),
        ]);
        assert_eq!(
            parse(&fields).unwrap().edit,
            CatalogEdit::MatchSourceTrack {
                track: SourceTrackId::from_raw(3),
                from: Some(RecordingId::from_raw(8)),
                to: Some(RecordingId::from_raw(9))
            }
        );
    }

    #[test]
    fn performance_edits() {
        let grouped = parse(&fields(&[
            ("op", "set_performance"),
            ("recording", "4"),
            ("from", ""),
            ("to", "/performance/9"),
        ]))
        .unwrap();
        assert_eq!(
            grouped.edit,
            CatalogEdit::SetPerformance {
                recording: RecordingId::from_raw(4),
                from: None,
                to: Some(PerformanceId::from_raw(9))
            }
        );
        assert!(
            parse(&fields(&[
                ("op", "set_performance"),
                ("recording", "4"),
                ("to", "/work/9")
            ]))
            .is_err()
        );
    }

    #[test]
    fn invalid_forms_explain_themselves() {
        assert!(parse(&fields(&[("op", "rename_work"), ("work", "x")])).is_err());
        assert!(parse(&fields(&[("op", "explode")])).is_err());
        assert!(
            parse(&fields(&[
                ("op", "set_headline"),
                ("work", "1"),
                ("from", "composer"),
                ("to", "drummer")
            ]))
            .is_err()
        );
        // Off-site return paths are ignored.
        assert_eq!(return_to(&fields(&[("return_to", "//evil")])).as_str(), "/");
    }
}
