//! dd — convert and copy a file.
#![forbid(unsafe_code)]

use std::fs::{File, OpenOptions};
use std::io::{self, Read, Write};

/// dd parameters.
#[derive(Debug, Default, Clone)]
pub struct DdOpts {
    pub ifile: Option<String>,
    pub ofile: Option<String>,
    pub ibs: usize,
    pub obs: usize,
    pub bs: Option<usize>,
    pub count: Option<u64>,
    pub skip: u64,
    pub seek: u64,
    pub conv: Vec<String>,
}

/// Run dd with given options; returns (bytes_in, bytes_out).
pub fn run(opts: &DdOpts) -> io::Result<(u64, u64)> {
    let ibs = opts.bs.unwrap_or(opts.ibs.max(1));
    let obs = opts.bs.unwrap_or(opts.obs.max(1));
    let mut input: Box<dyn Read> = if let Some(f) = &opts.ifile {
        Box::new(File::open(f)?)
    } else {
        Box::new(io::stdin())
    };
    // skip input blocks
    let skip_bytes = opts.skip * ibs as u64;
    if skip_bytes > 0 {
        let mut remaining = skip_bytes;
        let mut buf = vec![0u8; 65536];
        while remaining > 0 {
            let want = remaining.min(buf.len() as u64) as usize;
            let n = input.read(&mut buf[..want])?;
            if n == 0 {
                break;
            }
            remaining -= n as u64;
        }
    }
    let mut output: Box<dyn Write> = if let Some(f) = &opts.ofile {
        let file = if opts.conv.iter().any(|c| c == "notrunc") {
            OpenOptions::new().write(true).open(f)?
        } else {
            File::create(f)?
        };
        Box::new(file)
    } else {
        Box::new(io::stdout())
    };
    if opts.seek > 0 {
        // seek in output if it's a file — can't seek on Box<dyn Write>; approximate by writing zeros
        let zeros = vec![0u8; 65536];
        let mut remaining = opts.seek * obs as u64;
        while remaining > 0 {
            let chunk = remaining.min(zeros.len() as u64) as usize;
            output.write_all(&zeros[..chunk])?;
            remaining -= chunk as u64;
        }
    }
    let mut bytes_in = 0u64;
    let mut bytes_out = 0u64;
    let mut buf = vec![0u8; ibs];
    let mut count = opts.count.unwrap_or(u64::MAX);
    while count > 0 {
        let want = ibs.min(count as usize);
        match input.read(&mut buf[..want]) {
            Ok(0) => break,
            Ok(n) => {
                bytes_in += n as u64;
                output.write_all(&buf[..n])?;
                bytes_out += n as u64;
                count -= 1;
            }
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(e),
        }
    }
    output.flush()?;
    Ok((bytes_in, bytes_out))
}
