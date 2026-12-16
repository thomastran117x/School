//! Validated inputs and public response shapes for both collections.

use sea_orm::prelude::{DateTime, Uuid};
use serde::{Deserialize, Deserializer, Serialize};
use validator::Validate;

use super::{
    entities::{material, module},
    models::{ContentError, ContentVisibility, MaterialPayload, MaterialType},
    ordering::token,
};
use crate::error::{AppError, FieldError};

/// Omission leaves a field unchanged. Explicit null is invalid.
fn present<'de, D: Deserializer<'de>, T: Deserialize<'de>>(d: D) -> Result<Option<T>, D::Error> {
    T::deserialize(d).map(Some)
}

/// A new draft. Only materials require a payload.
#[derive(Deserialize, Validate)]
#[serde(deny_unknown_fields)]
pub(crate) struct Create {
    /// Display title.
    pub title: String,
    /// Required for a new material.
    #[serde(default, deserialize_with = "present")]
    pub payload: Option<MaterialPayload>,
}

/// One independently versioned edit.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Edit {
    /// Target in this collection.
    pub id: Uuid,
    /// Revision observed by the editor.
    pub version: u32,
    /// Replacement title.
    #[serde(default, deserialize_with = "present")]
    pub title: Option<String>,
    /// Replacement publication state.
    #[serde(default, deserialize_with = "present")]
    pub visibility: Option<ContentVisibility>,
    /// Complete replacement payload.
    #[serde(default, deserialize_with = "present")]
    pub payload: Option<MaterialPayload>,
}

/// A complete sibling permutation and its optimistic precondition.
#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Order {
    /// Every sibling, including drafts, in desired order.
    pub ordered_ids: Vec<Uuid>,
    /// Token for the order before the request or after the response.
    pub order_token: String,
}

/// The two mutually exclusive PATCH bodies.
#[derive(Deserialize)]
#[serde(untagged)]
pub(crate) enum Patch {
    /// Modify a single item.
    Edit(Edit),
    /// Replace one sibling order.
    Reorder(Order),
}

impl Validate for Patch {
    fn validate(&self) -> Result<(), validator::ValidationErrors> {
        if let Self::Edit(edit) = self
            && edit.title.is_none()
            && edit.visibility.is_none()
            && edit.payload.is_none()
        {
            let mut errors = validator::ValidationErrors::new();
            errors.add("id", validator::ValidationError::new("empty_edit"));
            return Err(errors);
        }
        Ok(())
    }
}

/// DELETE query parameters.
#[derive(Deserialize, Validate)]
#[serde(deny_unknown_fields)]
pub(crate) struct Delete {
    /// Target in this collection.
    pub id: Uuid,
    /// Revision observed by the editor.
    pub version: u32,
}

/// A safe, field-specific rejection.
pub(super) fn invalid(field: &str, message: &str) -> AppError {
    AppError::UnprocessableEntity(vec![FieldError {
        field: field.into(),
        code: "invalid".into(),
        message: message.into(),
    }])
}

impl From<ContentError> for AppError {
    fn from(value: ContentError) -> Self {
        let field = match value {
            ContentError::Title => "title",
            ContentError::Body => "payload.body",
            ContentError::Link => "payload.link_url",
        };
        invalid(field, &value.to_string())
    }
}

/// Only display fields are exposed, never storage metadata.
#[derive(Serialize)]
struct Payload {
    /// Selects the payload field.
    material_type: MaterialType,
    /// Plain text.
    #[serde(skip_serializing_if = "Option::is_none")]
    body: Option<String>,
    /// Normalized external URL.
    #[serde(skip_serializing_if = "Option::is_none")]
    link_url: Option<String>,
    /// Bound asset, omitted for unverified legacy placeholders.
    #[serde(skip_serializing_if = "Option::is_none")]
    file_id: Option<Uuid>,
}

/// Public item, with edit metadata only for instructors.
#[derive(Serialize)]
pub(crate) struct Item {
    /// Stable public identifier.
    id: Uuid,
    /// Display title.
    title: String,
    /// Student positions count only visible siblings.
    position: usize,
    /// Independently controlled publication state.
    visibility: ContentVisibility,
    /// Creation time in UTC.
    created_at: String,
    /// Last change in UTC.
    updated_at: String,
    /// Optimistic edit revision.
    #[serde(skip_serializing_if = "Option::is_none")]
    version: Option<u32>,
    /// Present on materials.
    #[serde(skip_serializing_if = "Option::is_none")]
    payload: Option<Payload>,
}

/// Format a MySQL UTC datetime for the API.
fn utc(time: DateTime) -> String {
    time.and_utc().to_rfc3339()
}

impl From<module::Model> for Item {
    fn from(row: module::Model) -> Self {
        Self {
            id: row.id,
            title: row.title,
            position: row.position as usize,
            visibility: row.visibility,
            created_at: utc(row.created_at),
            updated_at: utc(row.updated_at),
            version: Some(row.version),
            payload: None,
        }
    }
}

impl From<material::Model> for Item {
    fn from(row: material::Model) -> Self {
        Self {
            id: row.id,
            title: row.title,
            position: row.position as usize,
            visibility: row.visibility,
            created_at: utc(row.created_at),
            updated_at: utc(row.updated_at),
            version: Some(row.version),
            payload: Some(Payload {
                material_type: row.material_type,
                body: row.body,
                link_url: row.link_url,
                file_id: row.file_course_id.and(row.file_id),
            }),
        }
    }
}

/// A module with its visible materials.
#[derive(Serialize)]
struct Module {
    /// Module metadata.
    #[serde(flatten)]
    item: Item,
    /// Precondition for reordering materials.
    #[serde(skip_serializing_if = "Option::is_none")]
    order_token: Option<String>,
    /// Materials in presentation order.
    materials: Vec<Item>,
}

/// GET response.
#[derive(Serialize)]
pub(crate) struct Hierarchy {
    /// Precondition for reordering modules.
    #[serde(skip_serializing_if = "Option::is_none")]
    order_token: Option<String>,
    /// Modules in presentation order.
    modules: Vec<Module>,
}

impl Hierarchy {
    /// Strip editing information and close position gaps for non-managers.
    pub(super) fn new(
        course: Uuid,
        rows: Vec<(module::Model, Vec<material::Model>)>,
        editor: bool,
        manager: bool,
    ) -> Self {
        let shape = |mut item: Item, index| {
            if !editor {
                item.version = None;
            }
            if !manager {
                item.position = index;
            }
            item
        };
        let order_token = editor.then(|| token(course, rows.iter().map(|(m, _)| m.id)));
        let modules = rows
            .into_iter()
            .enumerate()
            .map(|(i, (m, children))| Module {
                order_token: editor.then(|| token(m.id, children.iter().map(|c| c.id))),
                item: shape(m.into(), i),
                materials: children
                    .into_iter()
                    .enumerate()
                    .map(|(j, c)| shape(c.into(), j))
                    .collect(),
            })
            .collect();
        Self {
            order_token,
            modules,
        }
    }
}
