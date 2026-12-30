//! Offline counts for the synthetic scripted backend in tools/bench-log-poll.py.
//! Read the complete set once so tokenizer startup is outside the polling measurements.

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let texts: Vec<String> = serde_json::from_reader(std::io::stdin().lock())?;
    let encoder = tiktoken_rs::cl100k_base().map_err(|e| e.to_string())?;
    let counts: Vec<_> = texts
        .iter()
        .map(|text| encoder.encode_ordinary(text).len())
        .collect();
    serde_json::to_writer(std::io::stdout().lock(), &counts)?;
    Ok(())
}
