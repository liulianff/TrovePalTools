use super::{code, err, patch, project, Document, Output, Result, Swf};
use std::{
    fs,
    io::Write,
    path::{Path, PathBuf},
};
use swfdec_abc::Abc;

fn prefix(code: u16, body: &[u8]) -> Result<usize> {
    match code {
        code::DO_ABC => Ok(0),
        code::DO_ABC2 => body
            .get(4..)
            .and_then(|s| s.iter().position(|&b| b == 0))
            .map(|n| n + 5)
            .ok_or_else(|| "Invalid DoABC header".into()),
        _ => Err("Not a DoABC tag".into()),
    }
}

impl Document {
    /// Recompile the selected exported source and save a new movie.
    /// The source tree and original movie are never overwritten.
    pub fn write_back(&self, edited: &Path, animate: Option<&Path>) -> Result<PathBuf> {
        self.write_back_as(edited, animate, "swf", |_, movie| Ok(movie))
    }

    /// Package the verified movie before publishing a single new archive.
    pub fn write_back_tmod(
        &self,
        edited: &Path,
        animate: Option<&Path>,
        pack: impl FnOnce(&[u8], &[u8]) -> Result<Vec<u8>>,
    ) -> Result<PathBuf> {
        self.write_back_as(edited, animate, "tmod", |original, movie| {
            pack(original, &movie)
        })
    }
    fn write_back_as(
        &self,
        edited: &Path,
        animate: Option<&Path>,
        extension: &str,
        pack: impl FnOnce(&[u8], Vec<u8>) -> Result<Vec<u8>>,
    ) -> Result<PathBuf> {
        let export = edited
            .ancestors()
            .find(|p| p.join("doabc.json").is_file())
            .ok_or("Choose a file below doabc/<tag>/src")?;
        let tmp = tempfile::tempdir().map_err(err)?;
        let source = self.export(tmp.path(), Output::ByDoAbc, None)?;
        project::compile(&source, &self.swf.original_file, animate, Some(edited))?;
        let build = source.join("build");
        let report: serde_json::Value =
            serde_json::from_slice(&fs::read(build.join("patch.json")).map_err(err)?)
                .map_err(err)?;
        let plans = report
            .as_array()
            .filter(|p| !p.is_empty())
            .ok_or("Empty patch")?;
        let mut movie = Swf::parse(&self.swf.original_file).map_err(err)?;
        for report in plans {
            let index = report["donor"].as_u64().ok_or("Missing donor")?;
            let tag = usize::try_from(report["tag"].as_u64().ok_or("Missing tag")?).map_err(err)?;
            let pkg = report["package"].as_str().ok_or("Missing package")?;
            let cls = report["className"].as_str().ok_or("Missing class")?;
            let methods: Vec<String> =
                serde_json::from_value(report["methods"].clone()).map_err(err)?;
            if methods.is_empty() {
                return Err("No selected methods".into());
            }
            let library =
                Swf::parse_owned(fs::read(build.join(format!("donor{index}.swf"))).map_err(err)?)
                    .map_err(err)?;
            let mut donor = None;
            for t in &library.timeline.tags {
                if !matches!(t.code, code::DO_ABC | code::DO_ABC2) {
                    continue;
                }
                let abc = Abc::parse(&t.body[prefix(t.code, &t.body)?..]).map_err(err)?;
                let found = patch::owners(&abc, pkg, cls).next().is_some();
                if found && donor.replace(abc).is_some() {
                    return Err("Duplicate donor class".into());
                }
            }
            let target = movie
                .timeline
                .tags
                .get_mut(tag)
                .ok_or("Missing original tag")?;
            let offset = prefix(target.code, &target.body)?;
            let mut body = target.body[..offset].to_vec();
            body.extend(patch::transplant(
                &target.edited_body.as_ref().unwrap_or(&target.body)[offset..],
                &donor.ok_or("Missing compiled class")?,
                pkg,
                cls,
                &methods,
            )?);
            target.edited_body = Some(body);
        }
        let bytes = movie.save(movie.header.compression).map_err(err)?;
        let saved = Swf::parse(&bytes).map_err(err)?;
        let orig = &self.swf;
        if saved.header.compression != orig.header.compression
            || saved.header.version != orig.header.version
            || saved.movie_header_raw != orig.movie_header_raw
            || saved.timeline.trailer != orig.timeline.trailer
            || saved.timeline.tags.len() != orig.timeline.tags.len()
        {
            return Err("Movie structure changed".into());
        }
        for (i, (a, b)) in movie
            .timeline
            .tags
            .iter()
            .zip(&saved.timeline.tags)
            .enumerate()
        {
            if a.code != b.code
                || (a.edited_body.is_none() && a.long_header != b.long_header)
                || a.edited_body.as_ref().unwrap_or(&a.body) != &b.body
            {
                return Err(format!("Tag verification failed at {i}"));
            }
        }
        let bytes = pack(&self.swf.original_file, bytes)?;
        let mut out = tempfile::NamedTempFile::new_in(export).map_err(err)?;
        out.write_all(&bytes).map_err(err)?;
        out.as_file().sync_all().map_err(err)?;
        for n in 0..1000 {
            let path = export.join(if n == 0 {
                format!("rebuilt.{extension}")
            } else {
                format!("rebuilt ({n}).{extension}")
            });
            match out.persist_noclobber(&path) {
                Ok(_) => return Ok(path),
                Err(e) if e.error.kind() == std::io::ErrorKind::AlreadyExists => out = e.file,
                Err(e) => return Err(err(e)),
            }
        }
        Err("No available output name".into())
    }
}
