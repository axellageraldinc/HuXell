use huxell_common::shm;
fn main() {
    match shm::open_frames_shm() {
        Some(m) => {
            let s = m.shm();
            println!("magic={:x} version={} pid={} write_idx={} last={}", s.magic, s.version, s.active_pid, s.write_idx.load(std::sync::atomic::Ordering::Acquire), s.last_present_ns.load(std::sync::atomic::Ordering::Acquire));
        }
        None => println!("failed to open"),
    }
}
