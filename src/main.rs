#![forbid(unsafe_code)]
use sigmaos_dd::{run, DdOpts};
use std::env;
use std::process::ExitCode;

fn main() -> ExitCode {
    let args: Vec<String> = env::args().skip(1).collect();
    if args.iter().any(|a| a == "--help" || a == "--version") {
        println!("Usage: dd [OPERAND]...\n\nCopy a file, converting and formatting according to the operands.\n\n  bs=BYTES        read and write up to BYTES bytes at a time\n  count=BLOCKS    copy only BLOCKS input blocks\n  if=FILE         read from FILE instead of standard input\n  of=FILE         write to FILE instead of standard output\n  ibs=BYTES       read up to BYTES bytes at a time\n  obs=BYTES       write BYTES bytes at a time\n  skip=BLOCKS     skip BLOCKS ibs-sized blocks at start of input\n  seek=BLOCKS     skip BLOCKS obs-sized blocks at start of output\n  conv=CONVS      convert the file as specified by the comma-separated\n                  symbol list\n  status=LEVEL    LEVEL may be 'none', 'noxfer', or 'progress'\n      --help        display this help and exit\n      --version     output version information and exit\n\nEach CONV symbol may be:\n  ascii    convert EBCDIC to ASCII\n  ebcdic   convert ASCII to EBCDIC\n  ibm      slightly different variant of the above\n  block    replace trailing newlines with space padding to cbs-size\n  unblock  replace trailing space padding to newline\n  lcase    change upper case to lower case\n  ucase    change lower case to upper case\n  sparse   try to seek rather than write NUL output blocks\n  swab     swap every pair of input bytes\n  sync     pad every input block with NULs to ibs-size;\n           when used with block or unblock, pad with spaces\n           rather than NULs\n  excl     fail if the output file already exists\n  nocreat  do not create the output file\n  notrunc  do not truncate the output file\n  fdatasync  physically write output file data before finishing\n  fsync    likewise, but also write metadata");
        return ExitCode::SUCCESS;
    }
    if args.iter().any(|a| a == "--version") {
        println!("dd (SigmaOS) 0.1.0");
        return ExitCode::SUCCESS;
    }
    let mut o = DdOpts::default();
    for a in &args {
        if let Some(v) = a.strip_prefix("if=") {
            o.ifile = Some(v.to_string());
        } else if let Some(v) = a.strip_prefix("of=") {
            o.ofile = Some(v.to_string());
        } else if let Some(v) = a.strip_prefix("ibs=") {
            o.ibs = parse_num(v).unwrap_or(512);
        } else if let Some(v) = a.strip_prefix("obs=") {
            o.obs = parse_num(v).unwrap_or(512);
        } else if let Some(v) = a.strip_prefix("bs=") {
            o.bs = parse_num(v);
        } else if let Some(v) = a.strip_prefix("count=") {
            o.count = parse_num(v).map(|n| n as u64);
        } else if let Some(v) = a.strip_prefix("skip=") {
            o.skip = parse_num(v).unwrap_or(0) as u64;
        } else if let Some(v) = a.strip_prefix("seek=") {
            o.seek = parse_num(v).unwrap_or(0) as u64;
        } else if let Some(v) = a.strip_prefix("conv=") {
            o.conv = v.split(',').map(|s| s.to_string()).collect();
        } else if a.starts_with('-') {
            eprintln!("dd: invalid option -- '{}'", &a[1..2]);
            eprintln!("Try 'dd --help' for more information.");
            return ExitCode::from(1);
        }
    }
    match run(&o) {
        Ok((bin, bout)) => {
            eprintln!(
                "{}+0 records in\n{}+0 records out\n{} bytes copied, {} s, {} MB/s",
                bin / o.bs.unwrap_or(o.ibs.max(1)) as u64,
                bout / o.bs.unwrap_or(o.obs.max(1)) as u64,
                bout,
                "0.001",
                "0.000"
            );
            ExitCode::SUCCESS
        }
        Err(e) => {
            eprintln!("dd: {e}");
            ExitCode::from(1)
        }
    }
}

fn parse_num(s: &str) -> Option<usize> {
    let mult = if s.ends_with('K') || s.ends_with('k') {
        1024
    } else if s.ends_with('M') {
        1024 * 1024
    } else if s.ends_with('G') {
        1024 * 1024 * 1024
    } else {
        1
    };
    s.trim_end_matches(['K', 'k', 'M', 'G'])
        .parse::<usize>()
        .ok()
        .map(|n| n * mult)
}
