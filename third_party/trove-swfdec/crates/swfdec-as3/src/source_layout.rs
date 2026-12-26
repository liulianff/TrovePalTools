//! Deterministic AS3 filenames, allocated before filtering or decompilation.
use super::*;
use std::collections::{HashMap, HashSet};
use std::fmt::Write;

#[derive(Default)]
struct Paths {
    used: HashSet<String>,
    next: HashMap<String, usize>,
}

impl Paths {
    // AS3ScriptExporter.exportActionScript: case-insensitive conflicts get
    // _2, _3, ... even when the host filesystem is case sensitive.
    fn claim(&mut self, path: String) -> String {
        let key = path.to_lowercase();
        if self.used.insert(key.clone()) {
            return path;
        }
        let stem = path.strip_suffix(".as").unwrap_or(&path);
        let n = self.next.entry(key).or_insert(2);
        loop {
            let candidate = format!("{stem}_{n}.as");
            *n += 1;
            if self.used.insert(candidate.to_lowercase()) {
                return candidate;
            }
        }
    }
}

// Treat namespace components as data, including file-private namespace
// URIs, empty package components, drive prefixes and Windows device names.
fn component(raw: &str) -> String {
    let mut name = String::new();
    for ch in raw.chars() {
        if ch.is_control() || r#"<>:"/\|?*"#.contains(ch) {
            write!(name, "_{:04x}", ch as u32).unwrap();
        } else {
            name.push(ch);
        }
    }
    let stem = name.split('.').next().unwrap().trim().to_uppercase();
    if name.is_empty()
        || name.ends_with([' ', '.'])
        || matches!(
            stem.as_str(),
            "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$"
        )
        || (stem.starts_with("COM") || stem.starts_with("LPT"))
            && stem.chars().count() == 4
            && stem.ends_with(char::is_numeric)
    {
        name.insert(0, '_');
        if name.ends_with([' ', '.']) {
            name.push('_');
        }
    }
    name
}

pub(super) fn source_path(pkg: &str, name: &str) -> String {
    let file = format!("{}.as", component(name));
    if pkg.is_empty() {
        file
    } else {
        let dirs: Vec<_> = pkg.split('.').map(component).collect();
        format!("{}/{file}", dirs.join("/"))
    }
}

#[derive(Default)]
pub(super) struct Layout {
    pub classes: HashMap<usize, String>,
    pub scripts: HashMap<usize, String>,
    pub diagnostics: String,
}

impl Layout {
    pub fn new(abc: &Abc, engine: As3Engine) -> Self {
        let mut paths = Paths::default();
        let mut layout = Self::default();
        let mut add = |index, raw: String, class| {
            let assigned = paths.claim(raw.clone());
            if raw != assigned {
                let kind = if class { "class" } else { "script" };
                writeln!(
                    layout.diagnostics,
                    "PATH {kind}={index} {raw:?} -> {assigned:?}"
                )
                .unwrap();
            }
            if class {
                layout.classes.insert(index, assigned);
            } else {
                layout.scripts.insert(index, assigned);
            }
        };
        if engine == As3Engine::Legacy {
            for ix in 0..abc.instances.len() {
                add(ix, class_source_path(abc, ix), true);
            }
        }
        for (i, script) in abc.scripts.iter().enumerate() {
            if engine == As3Engine::Fd {
                let classes = script_class_indices(abc, script);
                let first = primary_script_class(abc, &classes);
                for ix in classes {
                    if Some(ix) == first || public_script_class(abc, ix) {
                        add(ix, class_source_path(abc, ix), true);
                    }
                }
            }
            if let Some(path) = script_source_path(abc, script) {
                add(i, path, false);
            }
        }
        layout
    }

    pub fn paths(self) -> Vec<String> {
        let mut paths: Vec<_> = self
            .classes
            .into_values()
            .chain(self.scripts.into_values())
            .collect();
        paths.sort();
        paths
    }
}

/// Per-ABC selection uses the same names as source_paths(). Resolve collisions
/// across DoABC tags in movie order, including names omitted by the filter.
pub(super) fn resolve_movie_paths(
    export: &mut As3ClassExport,
    abc: &Abc,
    engine: As3Engine,
    all: &[&Abc],
) {
    if all.len() < 2 {
        return;
    }
    let Some(index) = all.iter().position(|&a| std::ptr::eq(a, abc)) else {
        return;
    };
    if index == 0 {
        return;
    }
    let mut paths = Paths::default();
    let mut remap = HashMap::new();
    for (i, &other) in all[..=index].iter().enumerate() {
        for local in source_paths(other, engine) {
            let dest = paths.claim(local.clone());
            if i == index && dest != local {
                remap.insert(local, dest);
            }
        }
    }
    for (name, _) in &mut export.files {
        if let Some(dest) = remap.remove(name) {
            writeln!(export.diagnostics, "PATH abc={index} {name:?} -> {dest:?}").unwrap();
            *name = dest;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn conflicts_reserve_generated_names_and_keep_case() {
        let mut paths = Paths::default();
        for (input, expected) in [
            ("p/Foo.as", "p/Foo.as"),
            ("p/foo_2.as", "p/foo_2.as"),
            ("P/foo.as", "P/foo_3.as"),
            ("p/Foo.as", "p/Foo_4.as"),
        ] {
            assert_eq!(paths.claim(input.into()), expected);
        }
    }
    #[test]
    fn package_components_cannot_escape_the_destination() {
        assert_eq!(source_path("com.example", "Thing"), "com/example/Thing.as");
        assert_eq!(
            source_path("FilePrivateNS:X", "aux"),
            "FilePrivateNS_003aX/_aux.as"
        );
        let path = source_path("..", "../foo\\src");
        assert!(!path.split('/').any(|s| matches!(s, "" | "." | "..")));
        assert!(!path.contains('\\'));
    }
}
