use huxell_common::config::Config;
fn main() {
    let p = std::path::Path::new("/home/axell/.config/huxell/config.toml");
    match Config::load(p) {
        Ok(c) => println!("OK hotkey={} metrics={}", c.hotkey_toggle, c.metrics.len()),
        Err(e) => println!("ERR {e}"),
    }
}
