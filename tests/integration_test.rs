use pretty_assertions::assert_eq;
use sigmaos_dd::{run, DdOpts};
use std::fs;

#[test]
fn copies_bytes() {
    let dir = std::env::temp_dir().join(format!("sigdd-{}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    let src = dir.join("src");
    let dst = dir.join("dst");
    fs::write(&src, b"hello world").unwrap();
    let o = DdOpts {
        ifile: Some(src.to_string_lossy().into()),
        ofile: Some(dst.to_string_lossy().into()),
        ibs: 512,
        obs: 512,
        ..Default::default()
    };
    let (i, _out) = run(&o).unwrap();
    assert_eq!(i, 11);
    assert_eq!(fs::read(&dst).unwrap(), b"hello world".to_vec());
    let _ = fs::remove_dir_all(&dir);
}
