//! Console prompts (the "connection dialog" of this viewer).

use std::io::{self, BufRead, Write};

use anyhow::{bail, Result};

pub fn line(msg: &str) -> Result<String> {
    print!("{msg}");
    io::stdout().flush()?;
    let mut s = String::new();
    if io::stdin().lock().read_line(&mut s)? == 0 {
        bail!("no input");
    }
    Ok(s.trim().to_string())
}

pub fn line_nonempty(msg: &str) -> Result<String> {
    loop {
        let s = line(msg)?;
        if !s.is_empty() {
            return Ok(s);
        }
    }
}

#[cfg(not(target_os = "ios"))]
pub fn password(msg: &str) -> Result<String> {
    Ok(rpassword::prompt_password(msg)?)
}
