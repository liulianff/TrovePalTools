use super::{code, err, read_cstr, Document, Engine, Result};
use serde_json::json;
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::Path,
};
use swfdec_abc::Abc;
use swfdec_as3::classgen::{multiname_import_kind, ImportKind};

pub(super) fn source_root(tag: usize) -> String {
    // Names may be empty, repeated or unsafe as filesystem components.
    format!("doabc/{tag:06}/src")
}

// Compc resolves wildcard imports against package directories on the source
// path. A namespace set can mention a package without referencing any class
// in it. Keep the import and its lookup semantics without inventing a class.
#[derive(Default)]
pub(super) struct PackageDirs(BTreeMap<usize, BTreeSet<String>>);

impl PackageDirs {
    pub(super) fn collect(&mut self, tag: usize, text: &str) {
        for line in text
            .lines()
            .skip(2)
            .map(str::trim)
            .take_while(|l| l.starts_with("import "))
        {
            if let Some(pkg) = line
                .strip_prefix("import ")
                .and_then(|s| s.strip_suffix(".*;"))
            {
                // Player packages are supplied by playerglobal.
                if pkg == "flash" || pkg.starts_with("flash.") || pkg.starts_with("__AS3__.") {
                    continue;
                }
                if pkg.split('.').all(|s| {
                    !s.is_empty()
                        && s.chars()
                            .all(|c| c.is_alphanumeric() || matches!(c, '_' | '$'))
                }) {
                    self.0.entry(tag).or_default().insert(pkg.into());
                }
            }
        }
    }

    pub(super) fn create(
        mut self,
        project: &Path,
        abcs: &[(usize, Abc)],
        split: bool,
    ) -> Result<BTreeMap<usize, Vec<String>>> {
        let mut dirs = BTreeMap::new();
        for (tag, abc) in abcs {
            let Some(mut imports) = self.0.remove(tag) else {
                continue;
            };
            let mut wildcard = BTreeSet::new();
            for index in 1..=abc.pool.multinames.len() {
                match multiname_import_kind(abc, index as u32) {
                    ImportKind::Explicit(pkg, _) => {
                        imports.remove(&pkg);
                    }
                    ImportKind::Wildcards(pkgs) => wildcard.extend(pkgs),
                }
            }
            let root = if split {
                project.join(source_root(*tag))
            } else {
                project.to_owned()
            };
            for pkg in imports.intersection(&wildcard) {
                let path = pkg.replace('.', "/");
                if super::safe(&path).is_err() || root.join(&path).is_dir() {
                    continue;
                }
                fs::create_dir_all(root.join(&path)).map_err(err)?;
                dirs.entry(*tag).or_insert_with(Vec::new).push(path);
            }
        }
        Ok(dirs)
    }
}

impl Document {
    pub(super) fn write_doabc_manifest(
        &self,
        project: &Path,
        dirs: &BTreeMap<usize, Vec<String>>,
    ) -> Result<()> {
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
                "packageDirs": dirs.get(index).map(Vec::as_slice).unwrap_or_default(),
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
