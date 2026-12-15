//! Draft construction and the values persisted in the content tables.

use sea_orm::{ActiveValue::Set, IntoActiveModel, entity::prelude::*};
use thiserror::Error;
use url::Url;

use super::entities::{announcement, material, module};

/// Visibility of one item, subject to its ancestors' visibility.
#[derive(Clone, Copy, Debug, PartialEq, Eq, EnumIter, DeriveActiveEnum)]
#[sea_orm(rs_type = "String", db_type = "String(StringLen::N(16))")]
pub enum ContentVisibility {
    /// Only instructors and audited administrators can read this item.
    #[sea_orm(string_value = "DRAFT")]
    Draft,
    /// Released when all enclosing content is also visible.
    #[sea_orm(string_value = "PUBLISHED")]
    Published,
}

/// Discriminator of a stored material payload.
#[derive(Clone, Copy, Debug, PartialEq, Eq, EnumIter, DeriveActiveEnum)]
#[sea_orm(rs_type = "String", db_type = "String(StringLen::N(16))")]
pub enum MaterialType {
    /// Plain text.
    #[sea_orm(string_value = "TEXT")]
    Text,
    /// External web page.
    #[sea_orm(string_value = "LINK")]
    Link,
    /// Private file reference.
    #[sea_orm(string_value = "FILE")]
    File,
}

/// Exactly one input per material.
pub enum MaterialPayload {
    /// Plain text, preserving line breaks.
    Text(String),
    /// Absolute HTTP or HTTPS URL.
    Link(String),
    /// Opaque asset ID. No download or publication until #107.
    File(Uuid),
}

/// Input rejected before writing course content.
#[derive(Debug, Error, PartialEq, Eq)]
pub enum ContentError {
    /// Title is empty, overlong, or contains control characters.
    #[error("title must be 1 to 200 characters without control characters")]
    Title,
    /// Body is empty or overlong.
    #[error("body must contain text and be at most 10000 characters")]
    Body,
    /// Link cannot be stored as an absolute web URL.
    #[error("link must be an absolute HTTP or HTTPS URL of at most 2048 characters")]
    Link,
    /// A file cannot yet be published safely.
    #[error("file materials must remain drafts")]
    FilePublication,
}

/// Trim titles and count Unicode characters as MySQL does.
fn title(input: &str) -> Result<String, ContentError> {
    let value = input.trim();
    if value.is_empty() || value.chars().count() > 200 || value.chars().any(char::is_control) {
        return Err(ContentError::Title);
    }
    Ok(value.to_owned())
}

/// Preserve the author's formatting while rejecting empty messages.
fn body(input: String) -> Result<String, ContentError> {
    if input.trim().is_empty() || input.chars().count() > 10_000 {
        return Err(ContentError::Body);
    }
    Ok(input)
}

/// Require an explicit web scheme and check the size after URL encoding as well.
fn web_link(input: &str) -> Result<String, ContentError> {
    let value = input.trim();
    if value.chars().count() > 2048
        || value.chars().any(char::is_control)
        || !value.split_once("://").is_some_and(|(scheme, _)| {
            scheme.eq_ignore_ascii_case("https") || scheme.eq_ignore_ascii_case("http")
        })
    {
        return Err(ContentError::Link);
    }
    let url = Url::parse(value).map_err(|_| ContentError::Link)?;
    if !url.has_host() || url.as_str().len() > 2048 {
        return Err(ContentError::Link);
    }
    Ok(url.into())
}

/// Construct a private module with a new identifier.
pub fn draft_module(
    course_id: Uuid,
    name: &str,
    position: u32,
) -> Result<module::ActiveModel, ContentError> {
    Ok(module::ActiveModel {
        id: Set(Uuid::now_v7()),
        course_id: Set(course_id),
        title: Set(title(name)?),
        position: Set(position),
        visibility: Set(ContentVisibility::Draft),
        ..Default::default()
    })
}

/// Construct a private material with exactly one populated payload.
pub fn draft_material(
    module_id: Uuid,
    name: &str,
    position: u32,
    payload: MaterialPayload,
) -> Result<material::ActiveModel, ContentError> {
    let (kind, text, link, file) = match payload {
        MaterialPayload::Text(text) => (MaterialType::Text, Some(body(text)?), None, None),
        MaterialPayload::Link(url) => (MaterialType::Link, None, Some(web_link(&url)?), None),
        MaterialPayload::File(id) => (MaterialType::File, None, None, Some(id)),
    };
    Ok(material::ActiveModel {
        id: Set(Uuid::now_v7()),
        module_id: Set(module_id),
        title: Set(title(name)?),
        position: Set(position),
        visibility: Set(ContentVisibility::Draft),
        material_type: Set(kind),
        body: Set(text),
        link_url: Set(link),
        file_id: Set(file),
        ..Default::default()
    })
}

/// Prevent publishing a placeholder file, even before MySQL checks the row.
impl material::Model {
    /// Prepare a publication update for a validated non-file material.
    pub fn publish(self) -> Result<material::ActiveModel, ContentError> {
        if self.material_type == MaterialType::File {
            return Err(ContentError::FilePublication);
        }
        let mut update = self.into_active_model();
        update.visibility = Set(ContentVisibility::Published);
        Ok(update)
    }
}

/// Construct an unpublished announcement attributed to the acting user.
pub fn draft_announcement(
    course_id: Uuid,
    author_user_id: Uuid,
    name: &str,
    text: String,
) -> Result<announcement::ActiveModel, ContentError> {
    Ok(announcement::ActiveModel {
        id: Set(Uuid::now_v7()),
        course_id: Set(course_id),
        author_user_id: Set(author_user_id),
        title: Set(title(name)?),
        body: Set(body(text)?),
        visibility: Set(ContentVisibility::Draft),
        published_at: Set(None),
        ..Default::default()
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn drafts_validate_unicode_limits_and_preserve_text() {
        let id = Uuid::now_v7();
        let draft = draft_module(id, "  Week 1  ", 0).unwrap();
        assert_eq!(draft.title, Set("Week 1".to_owned()));
        assert_eq!(draft.visibility, Set(ContentVisibility::Draft));
        assert_eq!(draft.id.unwrap().get_version_num(), 7);
        assert!(title(&"é".repeat(200)).is_ok());
        for invalid in ["  ", "a\nb", &"é".repeat(201)] {
            assert_eq!(title(invalid), Err(ContentError::Title));
        }
        assert_eq!(body("\t\n".into()), Err(ContentError::Body));
        assert_eq!(body("é".repeat(10_001)), Err(ContentError::Body));
        let text = " a\n".to_owned();
        let post = draft_announcement(id, id, "News", text.clone()).unwrap();
        assert_eq!(post.body, Set(text));
        assert_eq!(post.published_at, Set(None));
        let draft =
            draft_material(id, "Text", 0, MaterialPayload::Text("é".repeat(10_000))).unwrap();
        assert_eq!(draft.material_type, Set(MaterialType::Text));
        assert_eq!((draft.link_url, draft.file_id), (Set(None), Set(None)));
    }

    #[test]
    fn links_are_bounded_absolute_web_urls() {
        for invalid in [
            "",
            "/relative",
            "javascript:alert(1)",
            "https:",
            "ftp://example.org",
            "https://bad host",
            "http://a\nb",
        ] {
            assert_eq!(web_link(invalid), Err(ContentError::Link));
        }
        assert!(web_link(&format!("https://example.org/{}", "a".repeat(2048))).is_err());
        assert!(web_link(&format!("https://example.org/{}", "é".repeat(400))).is_err());
        assert_eq!(
            web_link(" https://Example.org/a b ").unwrap(),
            "https://example.org/a%20b"
        );
        assert!(web_link("http://example.org").is_ok());
    }
}
