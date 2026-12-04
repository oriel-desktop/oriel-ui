//! Compiles the shaders to SPIR-V with `glslc`, so nothing is compiled at run time.

use std::path::PathBuf;
use std::process::Command;

fn main() {
    let shaders = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("shaders");
    let out = PathBuf::from(std::env::var("OUT_DIR").unwrap());
    println!(
        "cargo:rerun-if-changed={}",
        shaders.join("common.glsl").display()
    );
    for name in ["ui.vert", "ui.frag", "resolve.vert", "resolve.frag"] {
        let src = shaders.join(name);
        println!("cargo:rerun-if-changed={}", src.display());
        let status = Command::new("glslc")
            .args(["--target-env=vulkan1.3", "-O"])
            .arg(&src)
            .arg("-o")
            .arg(out.join(format!("{name}.spv")))
            .status()
            .unwrap_or_else(|e| panic!("cannot run glslc (install shaderc): {e}"));
        assert!(status.success(), "glslc failed for {name}");
    }
}
