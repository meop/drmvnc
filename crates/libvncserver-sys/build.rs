use std::env;
use std::path::PathBuf;

fn main() {
    let src = PathBuf::from(env::var("CARGO_MANIFEST_DIR").unwrap()).join("libvncserver");
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=wrapper.h");

    // libjpeg-turbo from its pinned release, static, with its SIMD encoders (REQUIRE_SIMD fails the build rather than
    // quietly making a slow one): Tight's JPEG mode, the lightest encoding for photos, video and slow links
    let jpeg_src = PathBuf::from(env::var("CARGO_MANIFEST_DIR").unwrap()).join("libjpeg-turbo");
    let mut jpeg = cmake::Config::new(&jpeg_src);
    for (key, value) in [
        ("ENABLE_SHARED", "OFF"),
        ("ENABLE_STATIC", "ON"),
        ("WITH_SIMD", "ON"),
        ("REQUIRE_SIMD", "ON"),
        ("WITH_TURBOJPEG", "OFF"),
        ("WITH_TOOLS", "OFF"),
        ("WITH_TESTS", "OFF"),
        ("CMAKE_POSITION_INDEPENDENT_CODE", "ON"),
        ("CMAKE_INSTALL_LIBDIR", "lib"),
    ] {
        jpeg.define(key, value);
    }
    let jpeg_dst = jpeg.build();
    let jpeg_include = jpeg_dst.join("include");
    let jpeg_lib = jpeg_dst.join("lib").join("libjpeg.a");

    let z_root = PathBuf::from(env::var("DEP_Z_ROOT").expect("libz-sys did not build zlib"));
    let z_include = env::var("DEP_Z_INCLUDE").expect("libz-sys gave no include path");

    // Only what a server on a LAN needs: zlib's and JPEG's encodings, threads, IPv6, websockets for noVNC. No TLS or crypto
    // library (VNC password auth uses LibVNCServer's own DES), no examples, tests or clients.
    let mut cfg = cmake::Config::new(&src);
    for (key, value) in [
        ("BUILD_SHARED_LIBS", "OFF"),
        ("LIBVNCSERVER_INSTALL", "ON"),
        ("WITH_ZLIB", "ON"),
        ("WITH_THREADS", "ON"),
        ("WITH_IPv6", "ON"),
        ("WITH_24BPP", "ON"),
        ("WITH_LZO", "OFF"),
        ("WITH_JPEG", "ON"),
        ("WITH_PNG", "OFF"),
        ("WITH_SDL", "OFF"),
        ("WITH_GTK", "OFF"),
        ("WITH_LIBSSHTUNNEL", "OFF"),
        ("WITH_GNUTLS", "OFF"),
        ("WITH_OPENSSL", "OFF"),
        ("WITH_GCRYPT", "OFF"),
        ("WITH_SYSTEMD", "OFF"),
        ("WITH_FFMPEG", "OFF"),
        ("WITH_TIGHTVNC_FILETRANSFER", "OFF"),
        ("WITH_WEBSOCKETS", "ON"),
        ("WITH_SASL", "OFF"),
        ("WITH_XCB", "OFF"),
        ("WITH_EXAMPLES", "OFF"),
        ("WITH_TESTS", "OFF"),
        ("WITH_QT", "OFF"),
        ("CMAKE_POSITION_INDEPENDENT_CODE", "ON"),
        ("CMAKE_INSTALL_LIBDIR", "lib"),
        // 0.9.15 asks for CMake 3.4, which CMake 4 no longer accepts without this
        ("CMAKE_POLICY_VERSION_MINIMUM", "3.5"),
    ] {
        cfg.define(key, value);
    }
    let z_lib = z_root.join("lib").join("libz.a");
    cfg.define("ZLIB_INCLUDE_DIR", &z_include);
    cfg.define("ZLIB_LIBRARY", &z_lib);
    cfg.define("JPEG_INCLUDE_DIR", &jpeg_include);
    cfg.define("JPEG_LIBRARY", &jpeg_lib);
    let dst = cfg.build();

    println!(
        "cargo:rustc-link-search=native={}",
        dst.join("lib").display()
    );
    println!("cargo:rustc-link-lib=static=vncserver");
    println!(
        "cargo:rustc-link-search=native={}",
        jpeg_dst.join("lib").display()
    );
    println!("cargo:rustc-link-lib=static=jpeg");
    println!("cargo:rustc-link-lib=dylib=pthread");

    let include = dst.join("include");
    let bindings = bindgen::Builder::default()
        .header("wrapper.h")
        .clang_arg(format!("-I{}", include.display()))
        .clang_arg(format!("-I{z_include}"))
        .allowlist_function("rfb.*")
        .allowlist_type("rfb.*")
        .allowlist_var("rfb.*")
        .derive_default(true)
        .generate()
        .expect("bindgen failed on rfb/rfb.h");
    let out = PathBuf::from(env::var("OUT_DIR").unwrap());
    bindings.write_to_file(out.join("rfb.rs")).unwrap();
}
