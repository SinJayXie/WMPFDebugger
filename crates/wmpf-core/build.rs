fn main() -> Result<(), Box<dyn std::error::Error>> {
    prost_build::compile_protos(
        &["proto/wa_remote_debug.proto"],
        &["proto/"],
    )?;
    Ok(())
}
