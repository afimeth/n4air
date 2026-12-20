// Compiles the C glue and links UxPlay's prebuilt protocol lib (see ../README.md).
fn main() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
    let lib = root.join("third_party/UxPlay/lib");
    cc::Build::new()
        .file("glue/n4glue.c")
        .include("glue")
        .include(&lib)
        .include(lib.join("llhttp"))
        .include(root.join("deps/prefix/include"))
        .define("STANDALONE", None)
        .define("TARGET_POSIX", None)
        .warnings(true)
        .compile("n4glue");
    println!("cargo:rustc-link-search=native={}", root.join("build/arm32").display());
    println!("cargo:rustc-link-search=native={}", root.join("deps/prefix/lib").display());
    println!("cargo:rustc-link-lib=static=airplay");
    println!("cargo:rustc-link-lib=static=plist-2.0");
    println!("cargo:rustc-link-lib=static=crypto");
    println!("cargo:rustc-link-lib=dylib=log");
    println!("cargo:rerun-if-changed=glue");
}
