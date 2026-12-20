//! Integration tests for sigmaos-dd — binary-level differential
//! coverage vs GNU dd plus API smoke tests.

use pretty_assertions::assert_eq;
use sigmaos_dd::{run, DdOpts};
use std::fs;
use std::io::Write;
use std::path::PathBuf;
use std::process::Command;

fn tmpdir(tag: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("sigdd-test-{}-{}", std::process::id(), tag));
    let _ = fs::remove_dir_all(&d);
    fs::create_dir_all(&d).unwrap();
    d
}

fn dd(prog: &Path, args: &[String]) -> (Vec<u8>, Vec<u8>, i32) {
    let out = Command::new(prog).args(args).output().unwrap();
    (out.stdout, out.stderr, out.status.code().unwrap_or(-1))
}

use std::path::Path;

/// stderr minus the nondeterministic xfer line.
fn norm_err(err: &[u8], progpath: &str) -> Vec<String> {
    String::from_utf8_lossy(err)
        .lines()
        .filter(|l| !l.contains("copied,"))
        .map(|l| l.replace(progpath, "dd").replace("./dd", "dd"))
        .collect()
}

fn seed(dir: &Path) {
    fs::write(dir.join("f.txt"), b"hello\nworld\n").unwrap();
    let mut v = Vec::new();
    let mut x: u64 = 0x9e3779b97f4a7c15;
    for _ in 0..4096 {
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        v.extend_from_slice(&x.to_le_bytes());
    }
    fs::write(dir.join("rand.bin"), v).unwrap();
    fs::write(dir.join("lines.txt"), b"aa\nbbbb\ncc\n").unwrap();
}

#[test]
fn gnu_differential_matrix() {
    let gnu = PathBuf::from("/usr/bin/dd");
    if !gnu.exists() {
        return;
    }
    let so_bin = PathBuf::from(env!("CARGO_BIN_EXE_dd"));
    let base = tmpdir("diff");

    let cases: Vec<Vec<&str>> = vec![
        vec!["if=f.txt"],
        vec!["if=f.txt", "bs=1"],
        vec!["if=rand.bin", "ibs=3", "obs=7", "count=5"],
        vec!["if=rand.bin", "bs=999", "count=4"],
        vec!["if=f.txt", "conv=ucase"],
        vec!["if=f.txt", "conv=lcase,swab"],
        vec!["if=f.txt", "conv=ebcdic"],
        vec!["if=f.txt", "conv=ibm"],
        vec!["if=f.txt", "conv=ascii"],
        vec!["if=lines.txt", "conv=block", "cbs=10"],
        vec!["if=lines.txt", "conv=unblock", "cbs=10"],
        vec!["if=rand.bin", "conv=swab", "bs=777", "count=5"],
        vec!["if=rand.bin", "conv=sync", "bs=1000", "count=3"],
        vec!["if=f.txt", "conv=sync,noerror", "bs=100"],
        vec!["if=f.txt", "count=1B"],
        vec!["if=f.txt", "skip=1B"],
        vec!["if=f.txt", "status=none"],
        vec!["if=f.txt", "status=noxfer"],
        vec!["if=f.txt", "bs=0x10"],
        vec!["if=f.txt", "conv=bogus"],
        vec!["if=f.txt", "iflag=bogus"],
        vec!["if=f.txt", "status=bogus"],
        vec!["if=f.txt", "foo=1"],
        vec!["if=f.txt", "conv=excl,nocreat"],
        vec!["if="],
        vec!["bs="],
        vec!["if=no-such-file-xyz"],
        vec!["if=f.txt", "oflag=append", "of=ap1", "conv=notrunc"],
        vec!["if=f.txt", "seek=2", "conv=notrunc", "of=s1"],
        vec!["if=f.txt", "bs=2x3"],
        vec!["if=f.txt", "bs=1KiB", "count=1"],
        vec!["if=f.txt", "conv=ebcdic,unblock", "cbs=10"],
        vec!["if=f.txt", "iflag=count_bytes", "count=5B"],
        vec!["if=f.txt", "iflag=skip_bytes", "skip=2B"],
    ];

    for (i, case) in cases.iter().enumerate() {
        let gdir = base.join(format!("g{i}"));
        let sdir = base.join(format!("s{i}"));
        fs::create_dir_all(&gdir).unwrap();
        fs::create_dir_all(&sdir).unwrap();
        seed(&gdir);
        seed(&sdir);
        let build = |d: &Path| -> Vec<String> {
            case.iter()
                .map(|a| {
                    let a = a.to_string();
                    if let Some(v) = a.strip_prefix("if=") {
                        format!("if={}/{}", d.display(), v)
                    } else if let Some(v) = a.strip_prefix("of=") {
                        format!("of={}/{}", d.display(), v)
                    } else {
                        a
                    }
                })
                .collect()
        };
        let (go, ge, gc) = dd(&gnu, &build(&gdir));
        let (sout, se, sc) = dd(&so_bin, &build(&sdir));
        assert_eq!(gc, sc, "exit code mismatch for {:?}", case);
        assert_eq!(go, sout, "stdout mismatch for {:?}", case);
        let gn = norm_err(&ge, &gnu.display().to_string())
            .into_iter()
            .map(|l| l.replace(&gdir.display().to_string(), "DIR"))
            .collect::<Vec<_>>();
        let sn = norm_err(&se, &so_bin.display().to_string())
            .into_iter()
            .map(|l| l.replace(&sdir.display().to_string(), "DIR"))
            .collect::<Vec<_>>();
        assert_eq!(gn, sn, "stderr mismatch for {:?}", case);
        // compare output artifacts
        for e in fs::read_dir(&gdir).unwrap() {
            let name = e.unwrap().file_name().to_string_lossy().to_string();
            if name == "o" || name == "e" {
                continue;
            }
            let gp = gdir.join(&name);
            let sp = sdir.join(&name);
            if gp.is_file() {
                assert!(sp.is_file(), "missing {} for {:?}", name, case);
                assert_eq!(
                    fs::read(&gp).unwrap(),
                    fs::read(&sp).unwrap(),
                    "file {} mismatch for {:?}",
                    name,
                    case
                );
            }
        }
    }
    let _ = fs::remove_dir_all(&base);
}

#[test]
fn api_run_returns_exit_code() {
    let dir = tmpdir("api");
    let src = dir.join("in");
    fs::write(&src, b"data").unwrap();
    let code = run(&DdOpts {
        prog: b"dd".to_vec(),
        operands: vec![
            format!("if={}", src.display()).into_bytes(),
            b"status=none".to_vec(),
        ],
    });
    assert_eq!(code, 0);
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn stdin_pipe_copy() {
    let so = PathBuf::from(env!("CARGO_BIN_EXE_dd"));
    let mut child = Command::new(&so)
        .args(["bs=4", "status=none"])
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(b"abcdefghijklmnop")
        .unwrap();
    let out = child.wait_with_output().unwrap();
    assert_eq!(out.stdout, b"abcdefghijklmnop");
    assert_eq!(out.status.code().unwrap(), 0);
}
