use std::io::Read;

use marion_core::ids::RAND_BYTES;

/// Fresh entropy for an id. Shared with `root`, which mints the root's `AgentId` the same way.
pub fn entropy() -> std::io::Result<[u8; RAND_BYTES]> {
    let mut bytes = [0; RAND_BYTES];
    std::fs::File::open("/dev/urandom")?.read_exact(&mut bytes)?;
    Ok(bytes)
}

/// Wall-clock milliseconds, the timestamp half of a UUIDv7.
pub fn unix_millis() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}
