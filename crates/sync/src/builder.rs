//! Builders for event bodies that carry base versions. A device takes the
//! bases from its local view; the server device (MCP, CLI, API) takes them
//! from the server state.

use crate::event::{Body, FieldChange};
use crate::hooks::Schema;
use crate::outcome::ConflictView;
use crate::record::Record;
use crate::types::{FieldId, RecordKey, Version};

fn field_version(rec: &Record, f: FieldId) -> Version {
    rec.fields.get(&f).map_or(Version::ZERO, |x| x.version)
}

/// `record_edit` with the record's current field versions as bases, and
/// the type field's version as `type_base` (§6.1).
pub fn edit(
    schema: &Schema,
    key: &RecordKey,
    rec: &Record,
    changes: Vec<(FieldId, Vec<u8>)>,
) -> Body {
    Body::RecordEdit {
        key: key.clone(),
        type_base: schema
            .type_field(key.rtype)
            .map(|tf| field_version(rec, tf)),
        fields: changes
            .into_iter()
            .map(|(field, value)| FieldChange {
                field,
                base: field_version(rec, field),
                value,
            })
            .collect(),
    }
}

pub fn delete(key: &RecordKey, rec: &Record) -> Body {
    Body::RecordDelete {
        key: key.clone(),
        base: rec.version,
    }
}

pub fn archive(key: &RecordKey, rec: &Record) -> Body {
    Body::RecordArchive {
        key: key.clone(),
        base: rec.version,
    }
}

pub fn restore(key: &RecordKey, rec: &Record) -> Body {
    Body::RecordRestore {
        key: key.clone(),
        base: rec.version,
    }
}

/// `conflict_resolve` with the target's current field versions as bases.
/// `choices` holds the chosen (or newly written) value per field.
pub fn resolve(
    conflict: &ConflictView,
    target: &Record,
    choices: Vec<(FieldId, Vec<u8>)>,
    restore: bool,
) -> Body {
    Body::ConflictResolve {
        conflict: conflict.id.clone(),
        fields: choices
            .into_iter()
            .map(|(field, value)| FieldChange {
                field,
                base: field_version(target, field),
                value,
            })
            .collect(),
        restore,
    }
}
