use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum PaperPreset {
    #[default]
    Amsart,
    #[serde(rename = "amsjournal")]
    AmsJournal,
    Article,
    Custom,
}

impl PaperPreset {
    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "amsart" | "ams" | "arxiv" => Some(Self::Amsart),
            "amsjournal" | "ams-journal" | "journal" => Some(Self::AmsJournal),
            "article" => Some(Self::Article),
            "custom" => Some(Self::Custom),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Amsart => "amsart",
            Self::AmsJournal => "amsjournal",
            Self::Article => "article",
            Self::Custom => "custom",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Amsart => "AMS preprint (arXiv)",
            Self::AmsJournal => "AMS journal (strict)",
            Self::Article => "Standard article",
            Self::Custom => "Custom preamble",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum PaperFontSize {
    #[serde(rename = "10pt")]
    Pt10,
    #[default]
    #[serde(rename = "11pt")]
    Pt11,
    #[serde(rename = "12pt")]
    Pt12,
}

impl PaperFontSize {
    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "10pt" | "10" => Some(Self::Pt10),
            "11pt" | "11" => Some(Self::Pt11),
            "12pt" | "12" => Some(Self::Pt12),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Pt10 => "10pt",
            Self::Pt11 => "11pt",
            Self::Pt12 => "12pt",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum EqNumbering {
    #[default]
    Reqno,
    Leqno,
}

impl EqNumbering {
    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "reqno" | "right" => Some(Self::Reqno),
            "leqno" | "left" => Some(Self::Leqno),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Reqno => "reqno",
            Self::Leqno => "leqno",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum ThmNumbering {
    #[default]
    Section,
    Subsection,
    Global,
}

impl ThmNumbering {
    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "section" => Some(Self::Section),
            "subsection" => Some(Self::Subsection),
            "global" => Some(Self::Global),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Section => "section",
            Self::Subsection => "subsection",
            Self::Global => "global",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum BibStyle {
    #[default]
    Amsalpha,
    Amsplain,
    Alpha,
    Plain,
}

impl BibStyle {
    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "amsalpha" => Some(Self::Amsalpha),
            "amsplain" => Some(Self::Amsplain),
            "alpha" => Some(Self::Alpha),
            "plain" => Some(Self::Plain),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Amsalpha => "amsalpha",
            Self::Amsplain => "amsplain",
            Self::Alpha => "alpha",
            Self::Plain => "plain",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum PaperMargins {
    #[default]
    Default,
    #[serde(rename = "1in")]
    In1,
    #[serde(rename = "1.25in")]
    In125,
    #[serde(rename = "0.75in")]
    In075,
}

impl PaperMargins {
    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "default" => Some(Self::Default),
            "1in" | "1.0in" => Some(Self::In1),
            "1.25in" => Some(Self::In125),
            "0.75in" => Some(Self::In075),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Default => "default",
            Self::In1 => "1in",
            Self::In125 => "1.25in",
            Self::In075 => "0.75in",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Default => "Preset default",
            Self::In1 => "1 in (6.5 in text)",
            Self::In125 => "1.25 in (6.0 in text)",
            Self::In075 => "0.75 in (7.0 in text)",
        }
    }
}

/// Optional paper formatting overrides layered across Global (`~/.config/autocrank/manuscript.toml`),
/// Project (`project.toml` `[manuscript_format]`), and Per-paper (`paper.toml` `[format]`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ManuscriptFormatConfig {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub preset: Option<PaperPreset>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub font_size: Option<PaperFontSize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub margins: Option<PaperMargins>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub eq_numbering: Option<EqNumbering>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thm_numbering: Option<ThmNumbering>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bib_style: Option<BibStyle>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub extra_preamble: Option<String>,
}

impl ManuscriptFormatConfig {
    pub fn is_empty(&self) -> bool {
        self.preset.is_none()
            && self.font_size.is_none()
            && self.margins.is_none()
            && self.eq_numbering.is_none()
            && self.thm_numbering.is_none()
            && self.bib_style.is_none()
            && self
                .extra_preamble
                .as_deref()
                .is_none_or(|s| s.trim().is_empty())
    }

    pub fn normalized(&self) -> Self {
        Self {
            preset: self.preset,
            font_size: self.font_size,
            margins: self.margins,
            eq_numbering: self.eq_numbering,
            thm_numbering: self.thm_numbering,
            bib_style: self.bib_style,
            extra_preamble: self
                .extra_preamble
                .as_deref()
                .map(|s| s.replace("\r\n", "\n"))
                .filter(|s| !s.trim().is_empty()),
        }
    }
}
