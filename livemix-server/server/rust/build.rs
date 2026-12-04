fn main() {
    let protoc = protoc_bin_vendored::protoc_bin_path().expect("vendored protoc");
    std::env::set_var("PROTOC", protoc);
    println!("cargo:rerun-if-changed=../livemix.proto");
    tonic_prost_build::configure()
        .compile_protos(&["../livemix.proto"], &["../"])
        .expect("compile livemix.proto");
}
