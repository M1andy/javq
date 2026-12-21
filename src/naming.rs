//! A source and its finished video share all labels except the version.
use regex::Regex;
use std::sync::LazyLock;

static VERSION: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(concat!(
        r"(?i)^(?<id>.+) - (?<version>Original|Restored)",
        r"(?<marker>-UC|-C)?(?: Copy (?<copy>[a-z]))?(?: - Part (?<part>[1-9]\d*))?$"
    ))
    .unwrap()
});
static LEGACY: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)(?:_restored(?:-extra)?| - restored)(?:_\d+)?$").unwrap());
static SUFFIX: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)^(?<marker>-UC|-C)?(?<copy> \(1\))?(?:-(?:cd|part)?(?<part>[1-9]\d*))?$")
        .unwrap()
});

pub struct Version {
    pub original: String,
    pub restored: String,
    pub finished: bool,
}

impl Version {
    /// Unknown source layouts keep the complete stem to avoid collisions.
    pub fn parse(folder: &str, stem: &str) -> Self {
        let name = LEGACY.replace(stem, "");
        let legacy = name.len() != stem.len();
        let mut base = name.as_ref();
        let mut finished = legacy;
        let mut labels = String::new();
        if let Some(m) = VERSION.captures(&name) {
            base = m.name("id").unwrap().as_str();
            finished |= m["version"].eq_ignore_ascii_case("Restored");
            if let Some(tag) = m.name("marker") {
                labels.push_str(&tag.as_str().to_ascii_uppercase());
            }
            if let Some(copy) = m.name("copy") {
                labels.push_str(&format!(" Copy {}", copy.as_str().to_ascii_uppercase()));
            }
            if let Some(part) = m.name("part") {
                labels.push_str(&format!(" - Part {}", part.as_str()));
            }
        } else if !folder.is_empty() {
            let fc2 = folder.replacen("FC2-PPV-", "FC2PPV-", 1);
            let tail = [folder, fc2.as_str()].into_iter().find_map(|prefix| {
                let head = name.get(..prefix.len())?;
                head.eq_ignore_ascii_case(prefix)
                    .then(|| &name[prefix.len()..])
            });
            if let Some(m) = tail.and_then(|s| SUFFIX.captures(s)) {
                base = folder;
                if let Some(tag) = m.name("marker") {
                    labels.push_str(&tag.as_str().to_ascii_uppercase());
                }
                if m.name("copy").is_some() {
                    labels.push_str(" Copy B");
                }
                if let Some(part) = m.name("part") {
                    labels.push_str(&format!(" - Part {}", part.as_str()));
                }
            }
        }
        Self {
            original: format!("{base} - Original{labels}"),
            restored: format!("{base} - Restored{labels}"),
            finished,
        }
    }
}
