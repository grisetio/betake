use std::io::Write;

fn main() -> std::io::Result<()> {
    std::io::stdout().write_all(betake_registry::dump().as_bytes())
}
