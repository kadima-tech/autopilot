/// Signals every process in a group; a group that is gone is ignored.
pub fn signal_group(leader: u32, signal: i32) {
    // SAFETY: plain signal delivery; -leader names the group a caller's child leads.
    unsafe {
        libc::kill(-(leader as i32), signal);
    }
}
