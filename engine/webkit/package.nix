{
  lib,
  stdenv,
  fetchurl,
  fetchFromGitHub,
  fetchpatch,
  unzip,
  autoPatchelfHook,
  patchelfUnstable,
  makeWrapper,
  callPackage,
  at-spi2-atk,
  brotli,
  cairo,
  enchant_2,
  expat,
  flite,
  fontconfig,
  freetype,
  glib,
  glib-networking,
  gst_all_1,
  harfbuzz,
  harfbuzzFull,
  hyphen,
  icu74,
  lcms,
  libavif,
  libbacktrace,
  libdrm,
  libepoxy,
  libevent,
  libgbm,
  libgcc,
  libgcrypt,
  libgpg-error,
  libjpeg8,
  libjxl,
  libopus,
  libpng,
  libsoup_3,
  libtasn1,
  libwebp,
  libwpe,
  libwpe-fdo,
  libxkbcommon,
  libxml2_13,
  libxslt,
  mesa,
  sqlite,
  systemdLibs,
  wayland,
  wayland-scanner,
  zlib,
  dejavu_fonts,
  liberation_ttf,
  noto-fonts-color-emoji,
}:

let
  pin = lib.importJSON ./pin.json;
  platforms = {
    aarch64-linux = "linux-arm64";
    x86_64-linux = "linux64";
  };
  system = stdenv.hostPlatform.system;
  archive =
    pin.archives.${
      platforms.${system}
        or (throw "Playwright WebKit is pinned for ${toString (builtins.attrNames platforms)}, not ${system}")
    };
  libjxl' = libjxl.overrideAttrs (finalAttrs: _: {
    version = "0.8.2";
    src = fetchFromGitHub {
      owner = "libjxl";
      repo = "libjxl";
      rev = "v${finalAttrs.version}";
      hash = "sha256-I3PGgh0XqRkCFz7lUZ3Q4eU0+0GwaQcVb6t4Pru1kKo=";
      fetchSubmodules = true;
    };
    outputs = [
      "out"
      "dev"
    ];
    patches = [
      (fetchpatch {
        url = "https://github.com/libjxl/libjxl/commit/22d12d74e7bc56b09cfb1973aa89ec8d714fa3fc.patch";
        hash = "sha256-X4fbYTMS+kHfZRbeGzSdBW5jQKw8UN44FEyFRUtw0qo=";
      })
    ];
    postPatch = ''
      substituteInPlace CMakeLists.txt \
        --replace "set(CMAKE_CXX_STANDARD 11)" "set(CMAKE_CXX_STANDARD 17)"
      substituteInPlace third_party/sjpeg/CMakeLists.txt \
        --replace-fail \
          'cmake_minimum_required(VERSION 2.8.7)' \
          'cmake_minimum_required(VERSION 3.5...3.10)'
    '';
    postInstall = "";
    cmakeFlags = [
      "-DJPEGXL_FORCE_SYSTEM_BROTLI=ON"
      "-DJPEGXL_FORCE_SYSTEM_HWY=ON"
      "-DJPEGXL_FORCE_SYSTEM_GTEST=ON"
    ];
  });
  fonts = callPackage ../chrome/fontconfig.nix {
    name = "playwright-webkit-fontconfig";
    fontDirectories = [
      dejavu_fonts
      liberation_ttf
      noto-fonts-color-emoji
    ];
  };
in
stdenv.mkDerivation {
  pname = "playwright-webkit";
  version = "${pin.browserVersion}-r${pin.revision}";
  src = fetchurl {
    inherit (archive) url sha256;
  };
  nativeBuildInputs = [
    unzip
    autoPatchelfHook
    patchelfUnstable
    makeWrapper
  ];
  buildInputs = [
    at-spi2-atk
    brotli
    cairo
    enchant_2
    expat
    flite
    fontconfig.lib
    freetype
    glib
    gst_all_1.gst-plugins-bad
    gst_all_1.gst-plugins-base
    gst_all_1.gstreamer
    harfbuzz
    harfbuzzFull
    hyphen
    icu74
    lcms
    libavif
    libbacktrace
    libdrm
    libepoxy
    libevent
    libgbm
    libgcc
    libgcrypt
    libgpg-error
    libjpeg8
    libjxl'
    libopus
    libpng
    libsoup_3
    libtasn1
    libwebp
    libwpe
    libwpe-fdo
    libxkbcommon
    libxml2_13
    libxslt
    sqlite
    systemdLibs
    wayland
    wayland-scanner
    zlib
  ];
  dontConfigure = true;
  dontBuild = true;
  patchelfFlags = [ "--no-clobber-old-sections" ];
  unpackPhase = ''
    runHook preUnpack
    unzip -q "$src"
    runHook postUnpack
  '';
  installPhase = ''
    runHook preInstall
    mkdir -p "$out"
    cp -R minibrowser-wpe protocol.json "$out/"
    rm -rf "$out/minibrowser-wpe/sys"
    wrapProgram "$out/minibrowser-wpe/bin/MiniBrowser" \
      --set FONTCONFIG_FILE "${fonts}/fonts.conf" \
      --set __EGL_VENDOR_LIBRARY_FILENAMES "${mesa}/share/glvnd/egl_vendor.d/50_mesa.json" \
      --set GBM_BACKENDS_PATH "${mesa}/lib/gbm" \
      --set LIBGL_DRIVERS_PATH "${mesa}/lib/dri" \
      --set WEBKIT_EXEC_PATH "$out/minibrowser-wpe/bin" \
      --set WEBKIT_INJECTED_BUNDLE_PATH "$out/minibrowser-wpe/lib" \
      --set WEBKIT_INSPECTOR_RESOURCES_PATH "$out/minibrowser-wpe/share" \
      --set-default WEBKIT_FORCE_COMPLEX_TEXT "1" \
      --prefix GIO_EXTRA_MODULES ":" "${glib-networking}/lib/gio/modules/" \
      --prefix LD_LIBRARY_PATH ":" "$out/minibrowser-wpe/lib"
    runHook postInstall
  '';
  meta.platforms = builtins.attrNames platforms;
}
