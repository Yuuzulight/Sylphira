fn main() {
    println!("cargo:rerun-if-changed=assets/sylphira.rc");
    println!("cargo:rerun-if-changed=assets/sylphira-icon.ico");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        embed_resource::compile_for(
            "assets/sylphira.rc",
            ["sylphira-host"],
            embed_resource::NONE,
        )
        .manifest_required()
        .expect("could not embed the Sylphira executable icon");
    }
}
