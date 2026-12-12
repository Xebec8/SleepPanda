fn main() {
    let dst = cmake::Config::new("native").build();

    println!("cargo:rustc-link-search=native={}/lib", dst.display());
    println!("cargo:rustc-link-lib=static=sleeppanda_randomx");
    println!("cargo:rustc-link-lib=static=randomx");

    #[cfg(target_os = "linux")]
    println!("cargo:rustc-link-lib=dylib=stdc++");
    #[cfg(target_os = "linux")]
    println!("cargo:rustc-link-lib=pthread");
    #[cfg(target_os = "macos")]
    println!("cargo:rustc-link-lib=dylib=c++");
    #[cfg(target_os = "windows")]
    println!("cargo:rustc-link-lib=dylib=advapi32");

    println!("cargo:rerun-if-changed=native/CMakeLists.txt");
    println!("cargo:rerun-if-changed=native/randomx_bridge.cpp");
}
