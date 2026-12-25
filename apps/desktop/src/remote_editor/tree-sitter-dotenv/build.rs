fn main() {
    println!("cargo:rerun-if-changed=src");
    let mut build = cc::Build::new();
    if build.get_compiler().is_like_msvc() {
        build.flag("/utf-8");
    }
    build
        .std("c11")
        .include("src")
        .files(["src/parser.c", "src/scanner.c"])
        .compile("tree-sitter-dotenv");
}
