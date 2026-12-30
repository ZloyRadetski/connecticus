use embed_manifest::{embed_manifest, manifest::ExecutionLevel, new_manifest};

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    // Creating a network adapter on Windows needs administrator rights.
    if std::env::var_os("CARGO_CFG_WINDOWS").is_some() {
        embed_manifest(
            new_manifest("Connecticus")
                .requested_execution_level(ExecutionLevel::RequireAdministrator),
        )
        .expect("manifest");
        println!("cargo:rerun-if-changed=assets");
        embed_resource::compile("assets/icon.rc", embed_resource::NONE)
            .manifest_required()
            .expect("icon");
    }

    let config = slint_build::CompilerConfiguration::new().with_style("fluent".into());
    slint_build::compile_with_config("ui/app.slint", config).expect("ui");
}
