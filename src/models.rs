use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Default, Deserialize, Serialize)]
pub struct EntriesResponse {
    #[serde(default)]
    pub total: i64,
    #[serde(default)]
    pub entries: Vec<Entry>,
}

#[derive(Debug, Clone, Default, Deserialize, Serialize)]
pub struct Entry {
    #[serde(default)]
    pub id: i64,
    #[serde(default)]
    pub status: String,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub url: String,
    #[serde(default)]
    pub published_at: String,
    #[serde(default)]
    pub content: String,
    #[serde(default)]
    pub author: String,
    #[serde(default)]
    pub starred: bool,
    #[serde(default)]
    pub reading_time: i32,
    #[serde(default)]
    pub feed: Feed,
}

#[cfg(test)]
impl Entry {
    pub fn is_unread(&self) -> bool {
        self.status.eq_ignore_ascii_case("unread")
    }
}

#[derive(Debug, Clone, Default, Deserialize, Serialize)]
pub struct FeedIconRef {
    #[serde(default)]
    pub feed_id: i64,
    #[serde(default)]
    pub icon_id: i64,
}

#[derive(Debug, Clone, Default, Deserialize, Serialize)]
pub struct FeedIcon {
    #[serde(default)]
    pub id: i64,
    #[serde(default)]
    pub data: String,
    #[serde(default)]
    pub mime_type: String,
}

#[derive(Debug, Clone, Default, Deserialize, Serialize)]
pub struct Feed {
    #[serde(default)]
    pub id: i64,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub site_url: String,
    #[serde(default)]
    pub category: Option<Category>,
    #[serde(default)]
    pub icon: Option<FeedIconRef>,
}

impl Feed {
    pub fn icon_id(&self) -> Option<i64> {
        self.icon.as_ref().map(|i| i.icon_id).filter(|&id| id > 0)
    }
}

#[derive(Debug, Clone, Default, Deserialize, Serialize)]
pub struct Category {
    #[serde(default)]
    pub id: i64,
    #[serde(default)]
    pub title: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum StatusFilter {
    Unread,
    Starred,
    All,
    Read,
}

impl StatusFilter {
    pub fn parse(value: &str) -> Self {
        match value.trim().to_ascii_lowercase().as_str() {
            "starred" => Self::Starred,
            "all" => Self::All,
            "read" => Self::Read,
            _ => Self::Unread,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SortMode {
    PublishedDesc,
    PublishedAsc,
    ChangedDesc,
}

impl SortMode {
    pub fn parse(value: &str) -> Self {
        match value.trim().to_ascii_lowercase().as_str() {
            "published_asc" => Self::PublishedAsc,
            "changed_desc" => Self::ChangedDesc,
            _ => Self::PublishedDesc,
        }
    }

    pub fn order_and_direction(self) -> (&'static str, &'static str) {
        match self {
            Self::PublishedDesc => ("published_at", "desc"),
            Self::PublishedAsc => ("published_at", "asc"),
            Self::ChangedDesc => ("changed_at", "desc"),
        }
    }
}

#[derive(Debug, Clone)]
pub struct EntryFilter {
    pub status: StatusFilter,
    pub sort: SortMode,
    pub search: String,
    pub limit: u32,
}
