//! Links the VC runtime into the binary on Windows (MSVC), so it runs without the Visual C++
//! Redistributable installed; the Universal CRT stays dynamic, as it is part of Windows.
fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    static_vcruntime::metabuild();
}
