//! `trove-swfdec` CLI — inspect, list and re-save SWF files without Java.

use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{bail, Context, Result};
use clap::{Parser, Subcommand};

use swfdec_abc::Abc;
use swfdec_core::container::Compression;
use swfdec_core::tags::{self, Tag, Timeline};
use swfdec_core::Swf;

#[derive(Parser)]
#[command(
    name = "trove-swfdec",
    version,
    about = "Byte-faithful SWF inspector (Trove / Flash / Scaleform GFX), no Java required"
)]
struct Cli {
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    /// Print header info, tag statistics and warnings
    Info { file: PathBuf },
    /// List tags; sprite children are indented with path prefixes
    Tags {
        file: PathBuf,
        /// Show header form and body length in hex
        #[arg(long)]
        raw: bool,
    },
    /// Print details of one tag addressed by index path, e.g. 12 or 12/3
    Tag { file: PathBuf, path: String },
    /// Re-save the file; unmodified files round-trip byte-exactly
    Save {
        input: PathBuf,
        output: PathBuf,
        /// keep|none|zlib|lzma|abc
        #[arg(long, default_value = "keep")]
        compression: String,
    },
    /// Export assets into <outdir>/<kind>/ folders
    Export {
        file: PathBuf,
        outdir: PathBuf,
        /// Comma-separated kinds: images,shapes,texts,binary (default all)
        #[arg(long, value_delimiter = ',')]
        kinds: Vec<String>,
    },
    /// Export the movie as a Flash .fla file (named after the SWF)
    Xfl {
        file: PathBuf,
        /// Output directory receiving <swf-name>.fla
        outdir: PathBuf,
        /// Write an unpacked XFL directory instead of the zipped .fla
        #[arg(long)]
        xfl: bool,
        /// Also write decompiled AS3 .as files beside the export
        #[arg(long)]
        scripts: bool,
        /// AS3 decompiler backend (fd or legacy); overrides TSD_ENGINE
        #[arg(long, value_parser = ["fd", "legacy"])]
        engine: Option<String>,
    },
    /// Replace an image tag's bitmap (PNG/JPEG input); keeps the tag type
    ReplaceImage {
        file: PathBuf,
        /// Tag path, e.g. 12 or 4/1
        path: String,
        image: PathBuf,
        output: PathBuf,
    },
    /// Replace a DefineEditText's initial text
    ReplaceText {
        file: PathBuf,
        path: String,
        text: String,
        output: PathBuf,
    },
    /// List all AVM1 script holders (DoAction/DoInitAction/buttons/clip events)
    Scripts { file: PathBuf },
    /// List constant-pool strings of a DoABC tag
    AbcStrings { file: PathBuf, path: String },
    /// Decompile AS3 classes into .as files (source level)
    Source {
        file: PathBuf,
        outdir: PathBuf,
        /// Only classes whose name contains this substring
        #[arg(long)]
        class: Option<String>,
        /// AS3 decompiler backend (fd or legacy); overrides TSD_ENGINE
        #[arg(long, value_parser = ["fd", "legacy"])]
        engine: Option<String>,
    },
    /// Re-assemble p-code from an edited listing file into the tag
    Assemble {
        file: PathBuf,
        path: String,
        /// Listing file (output of `pcode --save`), edited by you
        asmfile: PathBuf,
        output: PathBuf,
        /// ABC: which method body to replace
        #[arg(long)]
        method: Option<u32>,
    },
    /// Replace a constant-pool string inside a DoABC tag
    AbcReplaceString {
        file: PathBuf,
        path: String,
        old: String,
        new: String,
        output: PathBuf,
    },
    /// Disassemble p-code of one tag (AVM1 actions or AVM2 ABC methods)
    Pcode {
        file: PathBuf,
        path: String,
        /// ABC: method-body index
        #[arg(long)]
        method: Option<u32>,
        /// ABC: disassemble every method body
        #[arg(long)]
        all: bool,
        /// Write the listing to a file (for `assemble`)
        #[arg(long)]
        save: Option<PathBuf>,
    },
}

fn main() {
    let cli = Cli::parse();
    if let Err(e) = run(cli.cmd) {
        eprintln!("error: {e:#}");
        std::process::exit(1);
    }
}

fn run(cmd: Cmd) -> Result<()> {
    match cmd {
        Cmd::Info { file } => {
            let swf = open(&file)?;
            print_info(&swf);
        }
        Cmd::Tags { file, raw } => {
            let swf = open(&file)?;
            print_tags(&swf.timeline, raw);
        }
        Cmd::Tag { file, path } => {
            let swf = open(&file)?;
            let tag = tags::find_by_path(&swf.timeline, &path)
                .map_err(|e| anyhow::anyhow!("{}: {e}", file.display()))?;
            print_tag_detail(tag);
        }
        Cmd::Save {
            input,
            output,
            compression,
        } => {
            let swf = open(&input)?;
            let comp = if compression.eq_ignore_ascii_case("keep") {
                swf.header.compression
            } else {
                Compression::parse(&compression).with_context(|| {
                    format!("unknown compression {compression:?} (keep|none|zlib|lzma|abc)")
                })?
            };
            let bytes = swf.save(comp)?;
            fs::write(&output, &bytes).with_context(|| format!("writing {}", output.display()))?;
            let changed = bytes != swf.original_file;
            println!(
                "saved {} ({} bytes, compression {:?}{})",
                output.display(),
                bytes.len(),
                comp,
                if changed { ", rebuilt" } else { ", byte-exact" }
            );
        }
        Cmd::Export {
            file,
            outdir,
            kinds,
        } => {
            let swf = open(&file)?;
            run_export(&swf, &outdir, &kinds)?;
        }
        Cmd::Xfl {
            file,
            outdir,
            xfl,
            scripts,
            engine,
        } => {
            let swf = open(&file)?;
            let swf_name = file
                .file_stem()
                .map(|s| s.to_string_lossy().into_owned())
                .unwrap_or_default();
            let opts = swfdec_xfl::ExportOptions {
                xfl_dir: xfl,
                swf_name,
                scripts,
                as3_engine: if scripts {
                    Some(
                        swfdec_as3::classgen::resolve_as3_engine(engine.as_deref())
                            .map_err(anyhow::Error::msg)?,
                    )
                } else {
                    None
                },
            };
            let summary = swfdec_xfl::export(&swf, &outdir, &opts)
                .with_context(|| format!("exporting XFL to {}", outdir.display()))?;
            let (symbols, bitmaps, texts, fonts, layers, frames) = (
                summary.symbols,
                summary.bitmaps,
                summary.texts,
                summary.fonts,
                summary.layers,
                summary.frames,
            );
            println!(
                "exported {} ({} symbol(s), {} bitmap(s), {} text(s), {} font(s), {layers} layer(s), {frames} frame(s){})",
                summary.out_path.display(),
                symbols,
                bitmaps,
                texts,
                fonts,
                if scripts {
                    format!(", {} script file(s)", summary.script_files)
                } else {
                    String::new()
                }
            );
            if !summary.script_diagnostics.is_empty() {
                eprintln!(
                    "AS3 {} diagnostics{}:\n{}",
                    summary.script_engine.unwrap_or_default(),
                    summary
                        .script_diagnostics_path
                        .as_ref()
                        .map(|path| format!(" (saved to {})", path.display()))
                        .unwrap_or_default(),
                    summary.script_diagnostics
                );
            }
        }
        Cmd::ReplaceImage {
            file,
            path,
            image,
            output,
        } => {
            let mut swf = open(&file)?;
            let new_pixels = {
                let data =
                    fs::read(&image).with_context(|| format!("reading {}", image.display()))?;
                image::load_from_memory(&data)
                    .with_context(|| format!("decoding {}", image.display()))?
                    .to_rgba8()
            };
            let tag = swfdec_core::tags::find_by_path_mut(&mut swf.timeline, &path)
                .with_context(|| format!("locating tag {path}"))?;
            if !swfdec_core::images::IMAGE_TAG_CODES.contains(&tag.code) {
                bail!("tag {path} is not an image tag");
            }
            let has_alpha = matches!(
                tag.code,
                swfdec_core::tags::code::DEFINE_BITS_LOSSLESS2
                    | swfdec_core::tags::code::DEFINE_BITS_JPEG3
                    | swfdec_core::tags::code::DEFINE_BITS_JPEG4
            );
            let new_body = match tag.code {
                swfdec_core::tags::code::DEFINE_BITS_LOSSLESS
                | swfdec_core::tags::code::DEFINE_BITS_LOSSLESS2 => {
                    swfdec_core::images::encode_lossless_body(
                        tag.char_id().unwrap_or(0),
                        &new_pixels,
                        has_alpha,
                    )?
                }
                swfdec_core::tags::code::DEFINE_BITS_JPEG3
                | swfdec_core::tags::code::DEFINE_BITS_JPEG4 => {
                    swfdec_core::images::encode_jpeg_body(
                        tag.char_id().unwrap_or(0),
                        &new_pixels,
                        tag.code == swfdec_core::tags::code::DEFINE_BITS_JPEG4,
                    )?
                }
                // DefineBits (6) / DefineBitsJPEG2 (21) without alpha support:
                // keep the tag but store as-is type; re-encode as JPEG payload
                _ => {
                    // upgrade path: keep code, encode JPEG (no alpha)
                    let j = swfdec_core::images::encode_jpeg_body(
                        tag.char_id().unwrap_or(0),
                        &new_pixels,
                        false,
                    )?;
                    // strip to plain jpeg payload for JPEG2/DefineBits
                    let mut b = Vec::new();
                    b.extend_from_slice(&tag.char_id().unwrap_or(0).to_le_bytes());
                    b.extend_from_slice(&j[6..]); // jpeg data after id+offset
                    b
                }
            };
            let old_len = tag.body.len();
            let new_len = new_body.len();
            tag.edited_body = Some(new_body);
            save_swf(&swf, &output)?;
            println!(
                "replaced image at {path} ({old_len} -> {new_len} bytes), saved {}",
                output.display()
            );
        }
        Cmd::Source {
            file,
            outdir,
            class,
            engine,
        } => {
            let swf = open(&file)?;
            let engine = swfdec_as3::classgen::resolve_as3_engine(engine.as_deref())
                .map_err(anyhow::Error::msg)?;
            let mut files_written = Vec::new();
            let mut seen_paths = std::collections::HashSet::new();
            let mut diagnostics = String::new();
            fn collect_source_abcs(
                timeline: &swfdec_core::Timeline,
                prefix: &str,
                engine: swfdec_as3::classgen::As3Engine,
                abcs: &mut Vec<(String, Abc)>,
            ) -> anyhow::Result<()> {
                for (i, tag) in timeline.tags.iter().enumerate() {
                    let path = if prefix.is_empty() {
                        i.to_string()
                    } else {
                        format!("{prefix}/{i}")
                    };
                    if tag.code == swfdec_core::tags::code::DO_ABC
                        || tag.code == swfdec_core::tags::code::DO_ABC2
                    {
                        let abc_bytes = match extract_abc(tag) {
                            Ok(bytes) => bytes,
                            Err(error) if engine == swfdec_as3::classgen::As3Engine::Legacy => {
                                let _ = error;
                                continue;
                            }
                            Err(error) => {
                                return Err(error).with_context(|| {
                                    format!("extracting ABC for fd export at tag {path}")
                                });
                            }
                        };
                        let abc = match Abc::parse(&abc_bytes) {
                            Ok(abc) => abc,
                            Err(_error) if engine == swfdec_as3::classgen::As3Engine::Legacy => {
                                continue;
                            }
                            Err(error) => {
                                return Err(anyhow::anyhow!(
                                    "parsing ABC for fd export at tag {path}: {error}"
                                ));
                            }
                        };
                        abcs.push((path.clone(), abc));
                    }
                    if let Some(sp) = &tag.sprite {
                        collect_source_abcs(sp, &path, engine, abcs)?;
                    }
                }
                Ok(())
            }
            let mut parsed_abcs = Vec::new();
            collect_source_abcs(&swf.timeline, "", engine, &mut parsed_abcs)?;
            let all_abcs: Vec<_> = parsed_abcs.iter().map(|(_, abc)| abc).collect();
            let player = swfdec_xfl::player_traits();
            let movie_metadata = swfdec_as3::classgen::SwfMovieMetadata {
                document_class: swf.document_class(),
                width: swf.frame_rect.width_px().round() as i32,
                height: swf.frame_rect.height_px().round() as i32,
                background_color: swf
                    .background_color()
                    .map(|color| (color.r, color.g, color.b)),
                frame_rate: swf.frame_rate,
            };
            let matches = |path: &str| class.as_ref().is_none_or(|needle| path.contains(needle));
            let filter = class.as_ref().map(|_| &matches as &dyn Fn(&str) -> bool);
            for (path, abc) in &parsed_abcs {
                let export =
                    swfdec_as3::classgen::render_source_matching(
                        abc,
                        &player,
                        engine,
                        &all_abcs,
                        Some(&movie_metadata),
                        filter,
                    );
                if engine == swfdec_as3::classgen::As3Engine::Fd && !export.diagnostics.is_empty() {
                    use std::fmt::Write as _;
                    writeln!(diagnostics, "DoABC tag {path}\n{}", export.diagnostics)
                        .expect("writing to String");
                    if export
                        .diagnostics
                        .lines()
                        .any(|line| line.starts_with("ERROR "))
                    {
                        anyhow::bail!(
                            "fd AS3 export failed at tag {path}:\n{}",
                            export.diagnostics
                        );
                    }
                }
                for (as_path, source) in export.files {
                    if engine == swfdec_as3::classgen::As3Engine::Fd
                        && !seen_paths.insert(as_path.clone())
                    {
                        anyhow::bail!(
                            "fd AS3 export produced duplicate path {as_path:?} at tag {path}"
                        );
                    }
                    files_written.push((as_path, source));
                }
            }
            for (as_path, source) in &files_written {
                let full = outdir.join(as_path);
                if let Some(parent) = full.parent() {
                    std::fs::create_dir_all(parent)?;
                }
                if engine == swfdec_as3::classgen::As3Engine::Fd {
                    std::fs::write(&full, swfdec_as3::fd::writer::export_crlf(source).as_bytes())?;
                } else {
                    std::fs::write(&full, source)?;
                }
            }
            let count = files_written.len();
            let diagnostics_path =
                if engine == swfdec_as3::classgen::As3Engine::Fd && !diagnostics.is_empty() {
                    std::fs::create_dir_all(&outdir)?;
                    let path = outdir.join("as3-fd-diagnostics.txt");
                    std::fs::write(&path, &diagnostics)?;
                    Some(path)
                } else {
                    None
                };
            println!(
                "decompiled {count} class(es) with {engine} engine into {}",
                outdir.display()
            );
            for (f, _) in files_written.iter().take(10) {
                println!("  {f}");
            }
            if files_written.len() > 10 {
                println!("  … +{} more", files_written.len() - 10);
            }
            if !diagnostics.is_empty() {
                eprintln!(
                    "AS3 {engine} diagnostics{}:\n{diagnostics}",
                    diagnostics_path
                        .as_ref()
                        .map(|path| format!(" (saved to {})", path.display()))
                        .unwrap_or_default()
                );
            }
        }
        Cmd::AbcStrings { file, path } => {
            let swf = open(&file)?;
            let tag = swfdec_core::tags::find_by_path(&swf.timeline, &path)
                .with_context(|| format!("locating tag {path}"))?;
            let abc = swfdec_abc::Abc::parse(&extract_abc(tag)?)
                .with_context(|| format!("parsing ABC of tag {path}"))?;
            for (i, st) in abc.pool.strings.iter().enumerate() {
                println!("{i:>5}: {st:?}");
            }
        }
        Cmd::AbcReplaceString {
            file,
            path,
            old,
            new,
            output,
        } => {
            let mut swf = open(&file)?;
            let tag = swfdec_core::tags::find_by_path_mut(&mut swf.timeline, &path)
                .with_context(|| format!("locating tag {path}"))?;
            let mut abc = swfdec_abc::Abc::parse(&extract_abc(tag)?)
                .with_context(|| format!("parsing ABC of tag {path}"))?;
            let n = swfdec_abc::replace_string(&mut abc, &old, &new);
            if n == 0 {
                bail!("string {old:?} not found in constant pool");
            }
            let new_abc = abc.serialize();
            // rebuild the DoABC2 body: flags + name + abc
            let body = if tag.code == swfdec_core::tags::code::DO_ABC2 {
                let mut pos = 4;
                while pos < tag.body.len() && tag.body[pos] != 0 {
                    pos += 1;
                }
                pos += 1;
                let mut b = tag.body[..pos].to_vec();
                b.extend_from_slice(&new_abc);
                b
            } else {
                new_abc
            };
            tag.edited_body = Some(body);
            save_swf(&swf, &output)?;
            println!(
                "replaced {n} occurrence(s) of {old:?} -> {new:?}, saved {}",
                output.display()
            );
        }
        Cmd::Assemble {
            file,
            path,
            asmfile,
            output,
            method,
        } => {
            let mut swf = open(&file)?;
            let listing = fs::read_to_string(&asmfile)
                .with_context(|| format!("reading {}", asmfile.display()))?;
            let tag = swfdec_core::tags::find_by_path_mut(&mut swf.timeline, &path)
                .with_context(|| format!("locating tag {path}"))?;
            match tag.code {
                swfdec_core::tags::code::DO_ACTION => {
                    let lines: Vec<(usize, String)> = listing
                        .lines()
                        .filter_map(|l| {
                            let l = l.trim();
                            if l.is_empty() || l.starts_with("==") {
                                return None;
                            }
                            let (off, rest) = l.split_once(':')?;
                            let off: usize = off.trim().parse().ok()?;
                            Some((off, rest.trim().to_string()))
                        })
                        .collect();
                    if lines.is_empty() {
                        bail!("listing has no parsable lines (expected `offset: text`)");
                    }
                    let new_stream = swfdec_avm1::assemble_lines(&lines)?;
                    tag.edited_body = Some(new_stream);
                }
                swfdec_core::tags::code::DO_ABC2 | swfdec_core::tags::code::DO_ABC => {
                    let method_idx =
                        method.context("--method N is required for ABC tags")? as usize;
                    let abc_data = extract_abc(tag)?;
                    let mut abc = swfdec_abc::Abc::parse(&abc_data)
                        .with_context(|| format!("parsing ABC of tag {path}"))?;
                    let lines: Vec<(usize, String)> = listing
                        .lines()
                        .filter_map(|l| {
                            let l = l.trim();
                            if l.is_empty() || l.starts_with("==") {
                                return None;
                            }
                            let (off, rest) = l.split_once(':')?;
                            let off: usize = off.trim().parse().ok()?;
                            Some((off, rest.trim().to_string()))
                        })
                        .collect();
                    if lines.is_empty() {
                        bail!("listing has no parsable lines (expected `offset: text`)");
                    }
                    let new_code = swfdec_abc::assemble(&abc, &listing)?;
                    swfdec_abc::replace_method_body(&mut abc, method_idx, new_code)?;
                    let new_abc = abc.serialize();
                    let body = if tag.code == swfdec_core::tags::code::DO_ABC2 {
                        let mut pos = 4;
                        while pos < tag.body.len() && tag.body[pos] != 0 {
                            pos += 1;
                        }
                        pos += 1;
                        let mut b = tag.body[..pos].to_vec();
                        b.extend_from_slice(&new_abc);
                        b
                    } else {
                        new_abc
                    };
                    tag.edited_body = Some(body);
                }
                _ => bail!("tag {path} has no p-code to assemble"),
            }
            save_swf(&swf, &output)?;
            println!(
                "assembled {} into tag {path}, saved {}",
                asmfile.display(),
                output.display()
            );
        }
        Cmd::Scripts { file } => {
            let swf = open(&file)?;
            list_scripts(&swf);
        }
        Cmd::Pcode {
            file,
            path,
            method,
            all,
            save,
        } => {
            let swf = open(&file)?;
            let tag = swfdec_core::tags::find_by_path(&swf.timeline, &path)
                .with_context(|| format!("locating tag {path}"))?;
            let mut listing = String::new();
            match tag.code {
                swfdec_core::tags::code::DO_ACTION | swfdec_core::tags::code::DO_INIT_ACTION => {
                    let data = if tag.code == swfdec_core::tags::code::DO_INIT_ACTION {
                        &tag.body[2..]
                    } else {
                        &tag.body
                    };
                    listing.push_str("== AVM1 ==\n");
                    for l in swfdec_avm1::disassemble(data)? {
                        listing.push_str(&format!("{:>6}: {}\n", l.offset, l.text));
                    }
                }
                swfdec_core::tags::code::DO_ABC2 | swfdec_core::tags::code::DO_ABC => {
                    let abc_data = extract_abc(tag)?;
                    let abc = swfdec_abc::Abc::parse(&abc_data)
                        .with_context(|| format!("parsing ABC of tag {path}"))?;
                    let count = abc.bodies.len();
                    match (method, all) {
                        (Some(idx), _) => {
                            listing.push_str(&disasm_abc_method(&abc, idx as usize)?);
                        }
                        (None, true) => {
                            for i in 0..count {
                                listing.push_str(&disasm_abc_method(&abc, i)?);
                            }
                        }
                        _ => {
                            println!(
                                "ABC has {count} method bodies; use --method N (0..{}) or --all",
                                count.saturating_sub(1)
                            );
                        }
                    }
                }
                _ => bail!("tag {path} has no p-code (use DoAction/DoInitAction/DoABC/DoABC2)"),
            }
            match &save {
                Some(p) => {
                    fs::write(p, &listing).with_context(|| format!("writing {}", p.display()))?;
                    println!("listing saved to {}", p.display());
                }
                None => print!("{listing}"),
            }
        }
        Cmd::ReplaceText {
            file,
            path,
            text,
            output,
        } => {
            let mut swf = open(&file)?;
            let tag = swfdec_core::tags::find_by_path_mut(&mut swf.timeline, &path)
                .with_context(|| format!("locating tag {path}"))?;
            if tag.code != swfdec_core::tags::code::DEFINE_EDIT_TEXT {
                bail!("tag {path} is not a DefineEditText");
            }
            let mut et = swfdec_core::texts::decode_edit_text(&tag.body)?;
            et.initial_text = text;
            et.has_text = true;
            tag.edited_body = Some(swfdec_core::texts::encode_edit_text(&et)?);
            save_swf(&swf, &output)?;
            println!("replaced text at {path}, saved {}", output.display());
        }
    }
    Ok(())
}

/// Extracts the ABC payload from a DoABC2 (flags+name+abc) or DoABC (abc) body.
fn extract_abc(tag: &Tag) -> Result<Vec<u8>> {
    if tag.code == swfdec_core::tags::code::DO_ABC2 {
        if tag.body.len() < 5 {
            bail!("DoABC2 body too short");
        }
        // [flags u32][null-terminated name][abc data]
        let mut pos = 4;
        while pos < tag.body.len() && tag.body[pos] != 0 {
            pos += 1;
        }
        pos += 1;
        Ok(tag.body[pos..].to_vec())
    } else {
        Ok(tag.body.clone())
    }
}

fn disasm_abc_method(abc: &swfdec_abc::Abc, idx: usize) -> Result<String> {
    let body = abc
        .bodies
        .get(idx)
        .with_context(|| format!("no method body {idx} (have {})", abc.bodies.len()))?;
    let mut s = format!("== method body {idx} (method {}) ==\n", body.method);
    for l in swfdec_abc::disassemble(abc, &body.code)
        .with_context(|| format!("disassembling method body {idx}"))?
    {
        s.push_str(&format!("{:>6}: {}\n", l.offset, l.text));
    }
    Ok(s)
}

fn list_scripts(swf: &Swf) {
    fn walk(timeline: &Timeline, path: &mut Vec<usize>, count: &mut usize) {
        for (i, tag) in timeline.tags.iter().enumerate() {
            path.push(i);
            let p = path
                .iter()
                .map(|v| v.to_string())
                .collect::<Vec<_>>()
                .join("/");
            let label = match tag.code {
                swfdec_core::tags::code::DO_ACTION => Some(format!("DoAction ({p})")),
                swfdec_core::tags::code::DO_INIT_ACTION => {
                    let sprite = if tag.body.len() >= 2 {
                        u16::from_le_bytes([tag.body[0], tag.body[1]])
                    } else {
                        0
                    };
                    Some(format!("DoInitAction sprite={sprite} ({p})"))
                }
                swfdec_core::tags::code::DEFINE_BUTTON2 => {
                    Some(format!("DefineButton2 events ({p})"))
                }
                swfdec_core::tags::code::DO_ABC2 | swfdec_core::tags::code::DO_ABC => {
                    match extract_abc(tag)
                        .ok()
                        .and_then(|d| swfdec_abc::Abc::parse(&d).ok())
                    {
                        Some(abc) => Some(format!(
                            "{} methods={} classes={} ({p})",
                            tag.name(),
                            abc.bodies.len(),
                            abc.instances.len()
                        )),
                        None => Some(format!("{} (unparsable) ({p})", tag.name())),
                    }
                }
                _ => None,
            };
            if let Some(label) = label {
                *count += 1;
                let n = swfdec_avm1::disassemble(
                    match tag.code {
                        swfdec_core::tags::code::DO_INIT_ACTION => &tag.body[2..],
                        _ => &tag.body,
                    }
                    .to_vec()
                    .as_slice(),
                )
                .map(|v| v.len())
                .unwrap_or(0);
                println!("{label}: {n} lines");
            }
            if let Some(sprite) = &tag.sprite {
                walk(sprite, path, count);
            }
            path.pop();
        }
    }
    let mut count = 0;
    walk(&swf.timeline, &mut Vec::new(), &mut count);
    if count == 0 {
        println!("no AVM1 scripts found");
    }
}

fn save_swf(swf: &Swf, output: &PathBuf) -> Result<()> {
    let bytes = swf.save(swf.header.compression)?;
    fs::write(output, &bytes).with_context(|| format!("writing {}", output.display()))?;
    Ok(())
}

fn run_export(swf: &Swf, outdir: &PathBuf, kinds: &[String]) -> Result<()> {
    let want = |k: &str| kinds.is_empty() || kinds.iter().any(|v| v.eq_ignore_ascii_case(k));
    fs::create_dir_all(outdir).with_context(|| format!("creating {}", outdir.display()))?;

    // Walk the whole timeline once, remembering the JPEGTables context.
    fn walk<'a>(
        timeline: &'a Timeline,
        outdir: &Path,
        jtt: &mut Option<&'a [u8]>,
        counts: &mut std::collections::BTreeMap<String, usize>,
        want: &dyn Fn(&str) -> bool,
    ) -> Result<()> {
        for tag in &timeline.tags {
            match tag.code {
                swfdec_core::tags::code::JPEG_TABLES => {
                    // JPEGTables has no character ID and may be empty.
                    *jtt = Some(&tag.body);
                }
                c if swfdec_core::images::IMAGE_TAG_CODES.contains(&c) && want("images") => {
                    if let Ok(img) =
                        swfdec_core::images::decode_image_tag(c, &tag.body, *jtt)
                    {
                        let dir = outdir.join("images");
                        fs::create_dir_all(&dir)?;
                        let n = counts.entry("images".into()).or_insert(0);
                        *n += 1;
                        let (bytes, ext) = match img.kind {
                            swfdec_core::images::ImageKind::Jpeg if !img.has_alpha => {
                                (img.raw, "jpg")
                            }
                            swfdec_core::images::ImageKind::Png => (img.raw, "png"),
                            swfdec_core::images::ImageKind::Gif => (img.raw, "gif"),
                            _ => (swfdec_core::images::encode_png(&img.rgba)?, "png"),
                        };
                        fs::write(
                            dir.join(format!("img_{}_{}.{}", img.char_id, n, ext)),
                            bytes,
                        )?;
                    }
                }
                c if swfdec_core::shapes::SHAPE_TAG_CODES.contains(&c) && want("shapes") => {
                    if let Ok(shape) = swfdec_core::shapes::decode_shape_tag(c, &tag.body) {
                        let dir = outdir.join("shapes");
                        fs::create_dir_all(&dir)?;
                        let n = counts.entry("shapes".into()).or_insert(0);
                        *n += 1;
                        fs::write(
                            dir.join(format!("shape_{}_{}.svg", shape.char_id, n)),
                            swfdec_core::shapes::shape_to_svg(&shape),
                        )?;
                    }
                }
                c if swfdec_core::texts::STATIC_TEXT_TAG_CODES.contains(&c) && want("texts") => {
                    if let Ok(text) = swfdec_core::texts::decode_text_tag(c, &tag.body) {
                        let dir = outdir.join("texts");
                        fs::create_dir_all(&dir)?;
                        let n = counts.entry("texts".into()).or_insert(0);
                        *n += 1;
                        fs::write(
                            dir.join(format!("text_{}_{}.txt", text.char_id, n)),
                            static_text_plain(&text.records),
                        )?;
                    }
                }
                c if c == swfdec_core::tags::code::DEFINE_BINARY_DATA && want("binary") => {
                    if tag.body.len() >= 6 {
                        let id = u16::from_le_bytes([tag.body[0], tag.body[1]]);
                        let dir = outdir.join("binary");
                        fs::create_dir_all(&dir)?;
                        let n = counts.entry("binary".into()).or_insert(0);
                        *n += 1;
                        fs::write(dir.join(format!("bin_{}_{}.bin", id, n)), &tag.body[6..])?;
                    }
                }
                _ => {}
            }
            if let Some(sprite) = &tag.sprite {
                walk(sprite, outdir, jtt, counts, want)?;
            }
        }
        Ok(())
    }

    let mut counts = std::collections::BTreeMap::new();
    let mut jtt = None;
    walk(&swf.timeline, outdir, &mut jtt, &mut counts, &want)?;
    let total: usize = counts.values().sum();
    println!("exported {} asset(s) to {}:", total, outdir.display());
    for (k, v) in &counts {
        println!("  {k}: {v}");
    }
    if total == 0 {
        println!("  (nothing matched; available kinds: images, shapes, texts, binary)");
    }
    Ok(())
}

fn static_text_plain(records: &[swfdec_core::texts::TextRecord]) -> String {
    let mut out = String::new();
    for rec in records {
        // glyph indices are not text; emit the layout info line-wise
        if let Some(color) = &rec.color {
            out.push_str(&format!("[color {}] ", color.css()));
        }
        if rec.font_id != 0 {
            out.push_str(&format!("[font {} @{}] ", rec.font_id, rec.text_height));
        }
        out.push_str(&format!("glyphs:{} ", rec.glyphs.len()));
        out.push('\n');
    }
    out
}

fn open(file: &PathBuf) -> Result<Swf> {
    let data = fs::read(file).with_context(|| format!("reading {}", file.display()))?;
    Swf::parse_owned(data).with_context(|| format!("parsing {}", file.display()))
}

fn print_info(swf: &Swf) {
    let h = &swf.header;
    let sig: String = h.signature.iter().map(|b| char::from(*b)).collect();
    println!("signature:    {sig} ({:?})", h.compression);
    println!("version:      {}", h.version);
    println!(
        "file size:    declared {}, actual {}",
        h.file_size,
        swf.original_file.len()
    );
    if h.gfx {
        println!("format:       Scaleform GFX");
    }
    let r = &swf.frame_rect;
    println!(
        "frame size:   {:.1} x {:.1} px  (rect {}..{}, {}..{} twips)",
        r.width_px(),
        r.height_px(),
        r.x_min,
        r.x_max,
        r.y_min,
        r.y_max
    );
    println!("frame rate:   {}", swf.frame_rate);
    println!("frame count:  {}", swf.frame_count);

    let mut stats = Stats::default();
    walk(&swf.timeline, 0, &mut stats);
    println!(
        "tags:         {} total ({} top-level), {} sprites, max depth {}",
        stats.total, stats.top_level, stats.sprites, stats.max_depth
    );
    if stats.errors > 0 {
        println!("parse errors: {} tag(s) kept raw", stats.errors);
    }
    let body_len = swf.original_body.len();
    let timeline_len = body_len - swf.movie_header_raw.len();
    if !swf.timeline.trailer.is_empty() {
        println!(
            "trailer:      {} bytes after End tag (kept verbatim)",
            swf.timeline.trailer.len()
        );
    }
    println!(
        "body:         {body_len} bytes ({timeline_len} in tag stream, {} in movie header)",
        swf.movie_header_raw.len()
    );
    for w in &swf.warnings {
        println!("warning:      {w}");
    }
}

#[derive(Default)]
struct Stats {
    total: usize,
    top_level: usize,
    sprites: usize,
    errors: usize,
    max_depth: u32,
}

fn walk(timeline: &Timeline, depth: u32, stats: &mut Stats) {
    if depth == 0 {
        stats.top_level = timeline.tags.len();
    }
    stats.max_depth = stats.max_depth.max(depth);
    for tag in &timeline.tags {
        stats.total += 1;
        if tag.error.is_some() {
            stats.errors += 1;
        }
        if let Some(sprite) = &tag.sprite {
            stats.sprites += 1;
            walk(sprite, depth + 1, stats);
        }
    }
}

fn print_tags(timeline: &Timeline, raw: bool) {
    println!(
        "{:>6}  {:>9}  {:>4}  {:<28}  {:>8}",
        "#", "offset", "code", "name", "body"
    );
    list(timeline, &mut Vec::new(), raw);
}

fn list(timeline: &Timeline, path: &mut Vec<usize>, raw: bool) {
    let depth = path.len();
    for (i, tag) in timeline.tags.iter().enumerate() {
        let indent = "  ".repeat(depth);
        let path_str = {
            path.push(i);
            let s = path
                .iter()
                .map(|v| v.to_string())
                .collect::<Vec<_>>()
                .join("/");
            path.pop();
            s
        };
        let mut flags = String::new();
        if tag.long_header {
            flags.push('L');
        }
        if tag.sprite.is_some() {
            flags.push('S');
        }
        if tag.error.is_some() {
            flags.push('!');
        }
        let body_field = if raw {
            format!("{:#x}", tag.body.len())
        } else {
            format!("{}", tag.body.len())
        };
        println!(
            "{indent}{path_str:>6}  {offset:>9}  {code:>4}  {name:<28}  {body_field:>8}{}",
            if flags.is_empty() {
                String::new()
            } else {
                format!("  [{flags}]")
            },
            offset = tag.offset,
            code = tag.code,
            name = tag.name(),
        );
        if let Some(sprite) = &tag.sprite {
            path.push(i);
            list(sprite, path, raw);
            path.pop();
        }
    }
    if !timeline.trailer.is_empty() && depth == 0 {
        println!(
            "  ({} bytes after End tag, kept verbatim)",
            timeline.trailer.len()
        );
    }
}

fn print_tag_detail(tag: &Tag) {
    println!("tag:          {} (code {})", tag.name(), tag.code);
    println!("offset:       {} (within parent body)", tag.offset);
    println!(
        "header:       {} form, body {} bytes{}",
        if tag.long_header { "long" } else { "short" },
        tag.body.len(),
        if tag.edited_body.is_some() {
            " [EDITED]"
        } else {
            ""
        }
    );
    if let Some(id) = tag.char_id() {
        println!("char id:      {id}");
    }
    if let Some(declared) = tag.declared_len {
        println!("declared len: {declared} (truncated)");
    }
    if let Some(sprite) = &tag.sprite {
        println!(
            "sprite:       {} child tags, end {}, {} bytes trailer",
            sprite.tags.len(),
            if sprite.has_end() { "yes" } else { "NO" },
            sprite.trailer.len()
        );
    }
    if let Some(e) = &tag.error {
        println!("error:        {e}");
    }
    print_decoded_fields(tag);
    println!("body hex:     {}", tags::hex_preview(&tag.body, 64));
}

fn print_decoded_fields(tag: &Tag) {
    use swfdec_core::tags::code;
    let body = &tag.body;
    match tag.code {
        code::DEFINE_SHAPE | code::DEFINE_SHAPE2 | code::DEFINE_SHAPE3 | code::DEFINE_SHAPE4 => {
            if let Ok(s) = swfdec_core::shapes::decode_shape_tag(tag.code, body) {
                let (x0, y0, x1, y1) = swfdec_core::shapes::shape_bounds(&s);
                println!(
                    "shape:        {} fills, {} strokes, {} records, bounds ~{:.1},{:.1} .. {:.1},{:.1} px",
                    s.shape.fill_styles.len(),
                    s.shape.line_styles.len(),
                    s.shape.records.len(),
                    x0 / 20.0,
                    y0 / 20.0,
                    x1 / 20.0,
                    y1 / 20.0
                );
            }
        }
        code::PLACE_OBJECT2 | code::PLACE_OBJECT3 | code::PLACE_OBJECT4 | code::PLACE_OBJECT => {
            if let Ok(po) = swfdec_core::placeobject::decode_place_tag(tag.code, body, 9) {
                if let Some(m) = &po.matrix {
                    println!(
                        "matrix:       tx {:.1}px ty {:.1}px scale {:.3},{:.3}",
                        m.translate_x as f64 / 20.0,
                        m.translate_y as f64 / 20.0,
                        m.scale_x,
                        m.scale_y
                    );
                }
                if let Some(name) = &po.name {
                    println!("name:         {name:?}");
                }
                if let Some(id) = po.character_id {
                    println!("places char:  {id} at depth {}", po.depth);
                }
                if po.clip_depth.is_some() {
                    println!("clip depth:   {}", po.clip_depth.unwrap());
                }
                if !po.filters.is_empty() {
                    println!("filters:      {}", po.filters.len());
                }
            }
        }
        code::DEFINE_EDIT_TEXT => {
            if let Ok(t) = swfdec_core::texts::decode_edit_text(body) {
                println!(
                    "edit text:    var {:?} font {} height {} html {}",
                    t.variable_name, t.font_id, t.font_height, t.html
                );
                let text = if t.initial_text.chars().count() > 60 {
                    format!("{}…", &t.initial_text.chars().take(60).collect::<String>())
                } else {
                    t.initial_text.clone()
                };
                println!("initial text: {text:?}");
            }
        }
        code::DEFINE_TEXT | code::DEFINE_TEXT2 => {
            if let Ok(t) = swfdec_core::texts::decode_text_tag(tag.code, body) {
                let glyphs: usize = t.records.iter().map(|r| r.glyphs.len()).sum();
                println!("static text:  {} records, {glyphs} glyphs", t.records.len());
            }
        }
        code::DEFINE_FONT2 | code::DEFINE_FONT3 => {
            println!("font name:    {:?}", swfdec_core::fonts::font23_name(body));
        }
        code::GFX_EXPORTER_INFO => {
            if let Ok(e) = swfdec_core::gfx::decode_exporter_info(body) {
                println!(
                    "exporter:     version {:#x} prefix {:?} swf {:?}",
                    e.version, e.prefix, e.swf_name
                );
            }
        }
        code::GFX_DEFINE_EXTERNAL_IMAGE => {
            if let Ok(e) = swfdec_core::gfx::decode_external_image(body) {
                println!(
                    "ext image:    {}x{} {} {:?} -> {:?}",
                    e.target_width,
                    e.target_height,
                    swfdec_core::gfx::bitmap_format_name(e.bitmap_format),
                    e.export_name,
                    e.file_name
                );
            }
        }
        code::SET_BACKGROUND_COLOR => {
            if let Ok(c) = swfdec_core::placeobject::decode_set_background_color(body) {
                println!("background:   {}", c.css(255));
            }
        }
        _ => {}
    }
}
