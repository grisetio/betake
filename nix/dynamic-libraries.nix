{
  linux = {
    libraries = [
      "libc.so.6"
      "libm.so.6"
      "libgcc_s.so.1"
    ];
    loaders = {
      aarch64 = "ld-linux-aarch64.so.1";
      x86_64 = "ld-linux-x86-64.so.2";
    };
  };
  darwin = [
    "/usr/lib/libSystem.B.dylib"
  ];
}
