{
  lib,
  runCommand,
  fontconfig,
  fontDirectories,
  name ? "chrome-for-testing-fontconfig",
}:

let
  fcCache = lib.getExe' fontconfig "fc-cache";
  fcList = lib.getExe' fontconfig "fc-list";
  dirs = lib.concatMapStrings (font: "  <dir>${font}</dir>\n") fontDirectories;
  storePrefixes = lib.concatMapStringsSep " " (font: "-e ${font}/") fontDirectories;
in
runCommand name { } ''
  mkdir -p "$out/conf.d" "$out/cache"
  for rule in ${fontconfig.out}/etc/fonts/conf.d/*.conf; do
    if ! grep -q -E '<(include|dir|cachedir)[ >]' "$rule"; then
      cp -L "$rule" "$out/conf.d/"
    fi
  done
  cat > "$out/fonts.conf" <<EOF
  <?xml version="1.0"?>
  <!DOCTYPE fontconfig SYSTEM "urn:fontconfig:fonts.dtd">
  <fontconfig>
  ${dirs}  <include>$out/conf.d</include>
    <cachedir>$out/cache</cachedir>
  </fontconfig>
  EOF
  export FONTCONFIG_FILE="$out/fonts.conf"
  ${fcCache}
  rm -f "$out/cache/CACHEDIR.TAG"

  planted=$(find ${builtins.head fontDirectories}/ -name '*.ttf' | head -n 1)
  mkdir -p home/.fonts home/.fonts.conf.d data/fonts config/fontconfig/conf.d elsewhere
  cp "$planted" home/.fonts/
  cp "$planted" data/fonts/
  cp "$planted" elsewhere/
  for user in home/.fonts.conf home/.fonts.conf.d/50-planted.conf config/fontconfig/fonts.conf config/fontconfig/conf.d/50-planted.conf; do
    printf '<?xml version="1.0"?>\n<fontconfig><dir>%s</dir></fontconfig>\n' "$PWD/elsewhere" > "$user"
  done
  listed=$(HOME="$PWD/home" XDG_DATA_HOME="$PWD/data" XDG_CONFIG_HOME="$PWD/config" ${fcList} : file)
  if [ -z "$listed" ]; then
    echo "fonts.conf lists no font" >&2
    exit 1
  fi
  if printf '%s\n' "$listed" | grep -v -F ${storePrefixes}; then
    echo "fonts.conf lists the fonts above from outside the store" >&2
    exit 1
  fi
''
