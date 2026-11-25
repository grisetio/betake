{
  lib,
  stdenv,
  stdenvNoCC,
  fetchurl,
  unzip,
  autoPatchelfHook,
  makeWrapper,
  makeFontsConf,
  fontconfig,
  alsa-lib,
  at-spi2-atk,
  atk,
  cairo,
  cups,
  dbus,
  expat,
  glib,
  libGL,
  libgbm,
  libxkbcommon,
  nspr,
  nss,
  pango,
  pciutils,
  systemd,
  vulkan-loader,
  libx11,
  libxcb,
  libxcomposite,
  libxdamage,
  libxext,
  libxfixes,
  libxrandr,
  dejavu_fonts,
  liberation_ttf,
  noto-fonts-color-emoji,
}:

let
  pin = lib.importJSON ./pin.json;
  platforms = {
    aarch64-darwin = "mac-arm64";
    aarch64-linux = "linux-arm64";
  };
  system = stdenv.hostPlatform.system;
  archive =
    pin.archives.${
      platforms.${system}
        or (throw "Chrome for Testing is pinned for ${toString (builtins.attrNames platforms)}, not ${system}")
    };
  common = {
    pname = "chrome-for-testing";
    inherit (pin) version;
    src = fetchurl {
      inherit (archive) url sha256;
    };
    nativeBuildInputs = [
      unzip
    ]
    ++ lib.optionals stdenv.hostPlatform.isLinux [
      autoPatchelfHook
      makeWrapper
    ];
    dontConfigure = true;
    dontBuild = true;
    meta.platforms = builtins.attrNames platforms;
  };
  fonts = makeFontsConf {
    fontDirectories = [
      dejavu_fonts
      liberation_ttf
      noto-fonts-color-emoji
    ];
    impureFontDirectories = [ ];
    includes = [ "${fontconfig.out}/etc/fonts/conf.d" ];
  };
in
if stdenv.hostPlatform.isDarwin then
  stdenvNoCC.mkDerivation (
    common
    // {
      installPhase = ''
        runHook preInstall
        cp -R . "$out"
        runHook postInstall
      '';
      dontFixup = true;
    }
  )
else
  stdenv.mkDerivation (
    common
    // {
      buildInputs = [
        alsa-lib
        at-spi2-atk
        atk
        cairo
        cups
        dbus
        expat
        glib
        libgbm
        libxkbcommon
        nspr
        nss
        pango
        stdenv.cc.cc.lib
        systemd
        libx11
        libxcb
        libxcomposite
        libxdamage
        libxext
        libxfixes
        libxrandr
      ];
      appendRunpaths = lib.makeLibraryPath [
        libGL
        vulkan-loader
        pciutils
      ];
      installPhase = ''
        runHook preInstall
        cp -R . "$out"
        wrapProgram "$out/chrome" --set FONTCONFIG_FILE ${fonts}
        runHook postInstall
      '';
      postFixup = ''
        rm "$out/libvulkan.so.1"
        ln -s -t "$out" "${lib.getLib vulkan-loader}/lib/libvulkan.so.1"
      '';
    }
  )
