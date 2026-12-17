use huxell_common::{cpu::CpuReader, disk::DiskReader, gpu::GpuReader, ram::RamReader, sysinfo::SysReader};
fn main() {
    let mut g = GpuReader::new();
    let mut c = CpuReader::new();
    let mut r = RamReader::new();
    let mut d = DiskReader::new();
    let mut s = SysReader::new();
    let _ = c.read();
    let _ = r.read();
    let _ = d.read();
    let _ = s.read();
    std::thread::sleep(std::time::Duration::from_millis(300));
    println!("GPU: {:?}", g.read(0));
    println!("CPU: {:?}", c.read());
    println!("RAM: {:?}", r.read());
    println!("Disk: {:?}", d.read());
    println!("Sys: {:?}", s.read());
}