//! What a probe learned. A finding is **UNCONFIRMED** until the run that produced it is read by a
//! person; nothing here is guessed, and a probe that could not run records that it did not.

use std::io::Write;

/// Prints a finding and appends it to `target/live-findings.txt`.
pub fn finding(platform: &str, topic: &str, status: &str, text: &str) {
    let line = format!("[{status}] {platform} / {topic}: {text}");
    println!("{line}");
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("target")
        .join("live-findings.txt");
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    if let Ok(mut file) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
    {
        let _ = writeln!(file, "{line}");
    }
}

/// The finding of a probe that got an HTTP status: the status is the fact, the reading is not.
pub fn from_status(platform: &str, topic: &str, status: u16, reading: &str) {
    finding(
        platform,
        topic,
        "UNCONFIRMED",
        &format!("HTTP {status}: {reading} (read by a person before it is relied on)"),
    );
}
