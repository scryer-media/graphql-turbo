//! Writes the schema, for `cargo xtask ci bench`.

fn main() -> std::io::Result<()> {
    let runtime = tokio::runtime::Builder::new_current_thread().build()?;
    let _entered = runtime.enter();
    print!("{}", compile_schema::schema().sdl());
    Ok(())
}
