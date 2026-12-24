use serde::{Deserialize, Deserializer, Serialize, Serializer};
use std::{collections::BTreeMap, ffi::OsString, path::PathBuf};

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DraftAttachments {
    pub mentions: Vec<String>,
    #[serde(serialize_with = "serialize_images", deserialize_with = "deserialize_images")]
    pub images: BTreeMap<u32, PathBuf>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub files: Vec<String>,
}

impl DraftAttachments {
    pub fn is_empty(&self) -> bool { self.mentions.is_empty() && self.images.is_empty() && self.files.is_empty() }

    pub fn include(&mut self, other: Self) {
        self.images.extend(other.images);
        for (list, additions) in [(&mut self.mentions, other.mentions), (&mut self.files, other.files)] {
            for item in additions {
                if !list.contains(&item) { list.push(item); }
            }
        }
    }
}

#[derive(Serialize, Deserialize)]
#[serde(untagged)]
enum StoredPath<S, O> { Text(S), Native(O) }

fn serialize_images<S: Serializer>(images: &BTreeMap<u32, PathBuf>, serializer: S) -> Result<S::Ok, S::Error> {
    serializer.collect_map(images.iter().map(|(number, path)| {
        let native = StoredPath::Native(path.as_os_str());
        (number, path.to_str().map_or(native, StoredPath::Text))
    }))
}

fn deserialize_images<'de, D: Deserializer<'de>>(deserializer: D) -> Result<BTreeMap<u32, PathBuf>, D::Error> {
    let images = BTreeMap::<String, StoredPath<String, OsString>>::deserialize(deserializer)?;
    images.into_iter().map(|(key, path)| {
        let n = key.parse().map_err(serde::de::Error::custom)?;
        let path = match path { StoredPath::Text(s) => PathBuf::from(s), StoredPath::Native(s) => PathBuf::from(s) };
        Ok((n, path))
    }).collect()
}
