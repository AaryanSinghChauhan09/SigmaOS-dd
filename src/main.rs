#![forbid(unsafe_code)]
//! dd — faithful GNU coreutils 9.4 port entry point.
//! Option parsing (--help/--version only; operands are NAME=VALUE),
//! then the engine lives in sigmaos_dd::run.

use sigmaos_dd::{run, DdOpts};
use std::env;
use std::ffi::OsString;
use std::os::unix::ffi::OsStrExt;
use std::process::ExitCode;

fn prog_name(prog: &[u8]) -> Vec<u8> {
    prog.to_vec()
}

fn usage_success(prog: &[u8]) {
    let p = String::from_utf8_lossy(prog);
    let text = concat!(
        "Usage: {P} [OPERAND]...\n",
        "  or:  {P} OPTION\n",
        "Copy a file, converting and formatting according to the operands.\n",
        "\n",
        "  bs=BYTES        read and write up to BYTES bytes at a time (default: 512);\n",
        "                  overrides ibs and obs\n",
        "  cbs=BYTES       convert BYTES bytes at a time\n",
        "  conv=CONVS      convert the file as per the comma separated symbol list\n",
        "  count=N         copy only N input blocks\n",
        "  ibs=BYTES       read up to BYTES bytes at a time (default: 512)\n",
        "  if=FILE         read from FILE instead of stdin\n",
        "  iflag=FLAGS     read as per the comma separated symbol list\n",
        "  obs=BYTES       write BYTES bytes at a time (default: 512)\n",
        "  of=FILE         write to FILE instead of stdout\n",
        "  oflag=FLAGS     write as per the comma separated symbol list\n",
        "  seek=N          (or oseek=N) skip N obs-sized output blocks\n",
        "  skip=N          (or iseek=N) skip N ibs-sized input blocks\n",
        "  status=LEVEL    The LEVEL of information to print to stderr;\n",
        "                  'none' suppresses everything but error messages,\n",
        "                  'noxfer' suppresses the final transfer statistics,\n",
        "                  'progress' shows periodic transfer statistics\n",
        "\n",
        "N and BYTES may be followed by the following multiplicative suffixes:\n",
        "c=1, w=2, b=512, kB=1000, K=1024, MB=1000*1000, M=1024*1024, xM=M,\n",
        "GB=1000*1000*1000, G=1024*1024*1024, and so on for T, P, E, Z, Y, R, Q.\n",
        "Binary prefixes can be used, too: KiB=K, MiB=M, and so on.\n",
        "If N ends in 'B', it counts bytes not blocks.\n",
        "\n",
        "Each CONV symbol may be:\n",
        "\n",
        "  ascii     from EBCDIC to ASCII\n",
        "  ebcdic    from ASCII to EBCDIC\n",
        "  ibm       from ASCII to alternate EBCDIC\n",
        "  block     pad newline-terminated records with spaces to cbs-size\n",
        "  unblock   replace trailing spaces in cbs-size records with newline\n",
        "  lcase     change upper case to lower case\n",
        "  ucase     change lower case to upper case\n",
        "  sparse    try to seek rather than write all-NUL output blocks\n",
        "  swab      swap every pair of input bytes\n",
        "  sync      pad every input block with NULs to ibs-size; when used\n",
        "            with block or unblock, pad with spaces rather than NULs\n",
        "  excl      fail if the output file already exists\n",
        "  nocreat   do not create the output file\n",
        "  notrunc   do not truncate the output file\n",
        "  noerror   continue after read errors\n",
        "  fdatasync  physically write output file data before finishing\n",
        "  fsync     likewise, but also write metadata\n",
        "\n",
        "Each FLAG symbol may be:\n",
        "\n",
        "  append    append mode (makes sense only for output; conv=notrunc suggested)\n",
        "  direct    use direct I/O for data\n",
        "  directory  fail unless a directory\n",
        "  dsync     use synchronized I/O for data\n",
        "  sync      likewise, but also for metadata\n",
        "  fullblock  accumulate full blocks of input (iflag only)\n",
        "  nonblock  use non-blocking I/O\n",
        "  noatime   do not update access time\n",
        "  nocache   Request to drop cache.  See also oflag=sync\n",
        "  noctty    do not assign controlling terminal from file\n",
        "  nofollow  do not follow symlinks\n",
        "\n",
        "Sending a USR1 signal to a running 'dd' process makes it\n",
        "print I/O statistics to standard error and then resume copying.\n",
        "\n",
        "Options are:\n",
        "\n",
        "      --help        display this help and exit\n",
        "      --version     output version information and exit\n",
        "\n",
        "GNU coreutils online help: <https://www.gnu.org/software/coreutils/>\n",
        "Full documentation <https://www.gnu.org/software/coreutils/dd>\n",
        "or available locally via: info '(coreutils) dd invocation'\n",
    );
    // translation-bugs note when LC_MESSAGES isn't en_*
    let note = if lc_messages_is_en() {
        String::new()
    } else {
        "Report any translation bugs to <https://translationproject.org/team/>\n".to_string()
    };
    let full = text
        .replace("{P}", &p)
        .replace(
            "GNU coreutils online help: <https://www.gnu.org/software/coreutils/>\nFull documentation",
            &format!(
                "GNU coreutils online help: <https://www.gnu.org/software/coreutils/>\n{note}Full documentation"
            ),
        );
    print!("{full}");
    if !full.ends_with('\n') {
        println!();
    }
}

fn usage_version(prog: &[u8]) {
    let p = String::from_utf8_lossy(prog);
    // version text: program name is argv[0] basename per gnulib? dd
    // prints "dd (coreutils) 9.4" — uses program_name (basename).
    let base = p.rsplit('/').next().unwrap_or(&p);
    let base = base.strip_prefix("gnu.").unwrap_or(base);
    println!("{base} (coreutils) 9.4");
    println!("Copyright (C) 2023 Free Software Foundation, Inc.");
    println!("License GPLv3+: GNU GPL version 3 or later <https://gnu.org/licenses/gpl.html>.");
    println!("This is free software: you are free to change and redistribute it.");
    println!("There is NO WARRANTY, to the extent permitted by law.");
    println!();
    println!("Written by Paul Rubin, David MacKenzie, and Stuart Kemp.");
}

/// LC_MESSAGES check via `locale` output (forbid-safe).
fn lc_messages_is_en() -> bool {
    if let Ok(out) = std::process::Command::new("locale").output() {
        let s = String::from_utf8_lossy(&out.stdout);
        for line in s.lines() {
            if let Some(v) = line.strip_prefix("LC_MESSAGES=") {
                let v = v.trim_matches('"');
                return v == "C" || v == "POSIX" || v.starts_with("en");
            }
        }
    }
    true
}

fn try_help(prog: &[u8]) {
    eprintln!(
        "Try '{} --help' for more information.",
        String::from_utf8_lossy(prog)
    );
}

fn main() -> ExitCode {
    let argv: Vec<OsString> = env::args_os().collect();
    let prog: Vec<u8> = argv
        .first()
        .map(|s| s.as_bytes().to_vec())
        .unwrap_or_default();
    let prog_disp = prog_name(&prog);

    // getopt_long emulation: only --help/--version long options, no
    // short options. Permutes operands unless POSIXLY_CORRECT.
    let posix = env::var_os("POSIXLY_CORRECT").is_some();
    let mut operands: Vec<Vec<u8>> = Vec::new();
    let mut i = 1usize;
    let mut end_opts = false;
    while i < argv.len() {
        let arg = argv[i].as_bytes().to_vec();
        if end_opts || arg.is_empty() || arg[0] != b'-' || arg == b"-" {
            operands.push(arg);
            i += 1;
            if posix {
                // POSIXLY_CORRECT: stop option processing at first
                // non-option; rest are operands.
                while i < argv.len() {
                    operands.push(argv[i].as_bytes().to_vec());
                    i += 1;
                }
            }
            continue;
        }
        if arg == b"--" {
            end_opts = true;
            i += 1;
            continue;
        }
        if arg.starts_with(b"--") {
            let body = &arg[2..];
            let (name, has_eq, _val) = match body.iter().position(|&c| c == b'=') {
                Some(p) => (&body[..p], true, &body[p + 1..]),
                None => (body, false, &body[..0]),
            };
            // unique-prefix match against {help, version}
            let cands: Vec<&[u8]> = [b"help".as_slice(), b"version".as_slice()]
                .iter()
                .copied()
                .filter(|c| c.starts_with(name) && !name.is_empty())
                .collect();
            // exact match wins
            let exact = [b"help".as_slice(), b"version".as_slice()]
                .iter()
                .copied()
                .find(|c| *c == name);
            let chosen = exact.or(if cands.len() == 1 {
                Some(cands[0])
            } else {
                None
            });
            match chosen {
                Some(b"help") => {
                    if has_eq {
                        eprintln!(
                            "{}: option '--help' doesn't allow an argument",
                            String::from_utf8_lossy(&prog_disp)
                        );
                        try_help(&prog_disp);
                        return ExitCode::from(1);
                    }
                    usage_success(&prog_disp);
                    return ExitCode::SUCCESS;
                }
                Some(b"version") => {
                    if has_eq {
                        eprintln!(
                            "{}: option '--version' doesn't allow an argument",
                            String::from_utf8_lossy(&prog_disp)
                        );
                        try_help(&prog_disp);
                        return ExitCode::from(1);
                    }
                    usage_version(&prog_disp);
                    return ExitCode::SUCCESS;
                }
                _ => {
                    if cands.len() > 1 {
                        // ambiguous (impossible with 2 distinct names
                        // unless name is a prefix of both — 'v' vs 'h'
                        // can't collide; keep for completeness)
                        eprintln!(
                            "{}: option '--{}' is ambiguous",
                            String::from_utf8_lossy(&prog_disp),
                            String::from_utf8_lossy(name)
                        );
                    } else {
                        eprintln!(
                            "{}: unrecognized option '--{}'",
                            String::from_utf8_lossy(&prog_disp),
                            String::from_utf8_lossy(body)
                        );
                    }
                    try_help(&prog_disp);
                    return ExitCode::from(1);
                }
            }
        }
        // Short option: dd has none. GNU reports first char.
        let c = arg[1];
        eprintln!(
            "{}: invalid option -- '{}'",
            String::from_utf8_lossy(&prog_disp),
            c as char
        );
        try_help(&prog_disp);
        return ExitCode::from(1);
    }

    let code = run(&DdOpts {
        prog: prog_disp,
        operands,
    });
    ExitCode::from(code as u8)
}
