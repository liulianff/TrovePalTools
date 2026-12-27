use super::{code, err, read_cstr, Document, Engine, Result};
use serde_json::json;
use std::{collections::BTreeMap, fs, path::Path};

pub(super) fn source_root(tag: usize) -> String {
    // Names may be empty, repeated or unsafe as filesystem components.
    format!("doabc/{tag:06}/src")
}

impl Document {
    pub(super) fn write_doabc_manifest(&self, project: &Path) -> Result<()> {
        let mut by_tag = BTreeMap::new();
        let mut owners = BTreeMap::new();
        for file in &self.files {
            by_tag
                .entry(file.tag)
                .or_insert_with(Vec::new)
                .push(&file.path);
            owners
                .entry(&file.path)
                .or_insert_with(Vec::new)
                .push(file.tag);
        }
        owners.retain(|_, tags| tags.len() > 1);

        let mut roots = Vec::with_capacity(self.abcs.len());
        for (index, _) in self.abcs.iter() {
            let tag = &self.swf.timeline.tags[*index];
            let name = if tag.code == code::DO_ABC2 {
                read_cstr(&tag.body, 4).map(|(name, _)| name)
            } else {
                None
            };
            let root = source_root(*index);
            let dir = project.join(&root);
            let sources = by_tag.remove(index).unwrap_or_default();
            // Include ABCs without public source files in timeline order.
            fs::create_dir_all(&dir).map_err(err)?;
            // Case-insensitive volumes may merge two package directories.
            // List actual disk paths so the manifest also works after copying.
            let dir = fs::canonicalize(dir).map_err(err)?;
            let mut files = Vec::with_capacity(sources.len());
            let mut original_paths = BTreeMap::new();
            for file in sources {
                super::safe(file)?;
                if !dir.join(file).is_file() {
                    return Err(format!("Missing source in ABC {index}: {file}"));
                }
                let actual = fs::canonicalize(dir.join(file)).map_err(err)?;
                let relative = actual
                    .strip_prefix(&dir)
                    .map_err(err)?
                    .to_string_lossy()
                    .replace('\\', "/");
                if relative != *file {
                    original_paths.insert(relative.clone(), file);
                }
                files.push(relative);
            }
            roots.push(json!({
                "tagIndex": index,
                "tagCode": tag.code,
                "name": name,
                "sourceRoot": root,
                "files": files,
                "originalPaths": original_paths,
            }));
        }
        if !by_tag.is_empty() {
            return Err("Source index references an unknown ABC".into());
        }
        let manifest = json!({
            "version": 1,
            "movie": self.name,
            "engine": match self.engine { Engine::Fd => "fd", Engine::Legacy => "legacy" },
            "roots": roots,
            "duplicatePaths": owners,
        });
        fs::write(
            project.join("doabc.json"),
            serde_json::to_vec_pretty(&manifest).map_err(err)?,
        )
        .map_err(err)
    }
}
