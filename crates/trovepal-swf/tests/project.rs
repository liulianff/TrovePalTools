use std::{env, fs, path::PathBuf};
use trovepal_swf::{Document, Engine, Output};

#[test]
#[ignore = "requires SWFDEC_TESTDATA, SWF_ANIMATE and Python"]
fn project_preserves_both_variants_and_publishes_only_on_success() {
    let file = PathBuf::from(env::var_os("SWFDEC_TESTDATA").unwrap())
        .join("components/all-ui/bin/haes2x0luj.swf");
    let doc = Document::open("preview.swf".into(), fs::read(file).unwrap(), Engine::Fd).unwrap();
    let parent = tempfile::tempdir().unwrap();
    let out = parent.path();
    let plain = doc.export(out, Output::ByDoAbc, None).unwrap();
    assert!(!plain.join("build").exists());
    assert!(doc.export_project(out, &out.join("missing")).is_err());
    assert_eq!(fs::read_dir(out).unwrap().count(), 1);

    let animate = PathBuf::from(env::var_os("SWF_ANIMATE").unwrap());
    let project = doc.export_project(out, &animate).unwrap();
    assert_ne!(plain, project);
    assert_eq!(
        fs::read(plain.join("doabc.json")).unwrap(),
        fs::read(project.join("doabc.json")).unwrap()
    );
    let build = project.join("build");
    let reports: Vec<serde_json::Value> =
        serde_json::from_slice(&fs::read(build.join("build.json")).unwrap()).unwrap();
    assert_eq!(reports.len(), 2);
    let mut implementations = Vec::new();
    for (report, tag) in reports.iter().zip([52, 65]) {
        assert_eq!(report["buildMode"], "separate-implementation");
        assert_eq!(report["tagIndex"], tag);
        assert!(build.join(report["output"].as_str().unwrap()).is_file());
        let source = format!("doabc/{tag:06}/src/fl/livepreview/LivePreviewParent.as");
        let data = fs::read(project.join(&source)).unwrap();
        let binding = report["sourceBindings"][&source].as_str().unwrap();
        assert_eq!(data, fs::read(build.join(binding)).unwrap());
        implementations.push(data);
    }
    assert_ne!(implementations[0], implementations[1]);
}
