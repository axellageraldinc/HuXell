use huxell_common::{cpu::CpuReader, gpu::GpuReader, ram};
fn main() {
    let mut g = GpuReader::new();
    let mut c = CpuReader::new();
    let _ = c.read();
    std::thread::sleep(std::time::Duration::from_millis(300));
    println!("GPU: {:?}", g.read());
    println!("CPU: {:?}", c.read());
    println!("RAM: {:?}", ram::read());
}
