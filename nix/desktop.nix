# The Plasma application (desktop/kde), and the Rust library it is over
# (crates/desktop-ffi), built apart: a change to the pages does not build
# the emulators again.
{
  lib,
  stdenv,
  makeRustPlatform,
  rustToolchain,
  cmake,
  ninja,
  pkg-config,
  sdl3,
  vulkan-loader,
  cacert,
  wayland,
  wayland-protocols,
  wayland-scanner,
  zstd,
  kdePackages,
  # The commit built, for its About page ("-dirty": with changes).
  commit ? "",
}:

let
  inherit ((lib.importTOML ../Cargo.toml).workspace.package) version;
  root = ../.;
  meta = {
    homepage = "https://github.com/sebastka/texel";
    license = lib.licenses.mit;
    platforms = [
      "x86_64-linux"
      "aarch64-linux"
    ];
  };

  # The crates that are not ours, compiled from the manifests alone: built
  # again when a manifest, Cargo.lock, the toolchain or nixpkgs changes, not
  # with every commit (CI keeps it). The library's own derivation with empty
  # crates, so that Cargo takes the result for its own.
  dependencies = library.overrideAttrs {
    pname = "texel-app-dependencies";
    src = lib.fileset.toSource {
      inherit root;
      fileset = lib.fileset.unions [
        ../Cargo.toml
        ../Cargo.lock
        (lib.fileset.fileFilter (file: file.name == "Cargo.toml") ../crates)
      ];
    };
    postPatch = ''
      for crate in crates/*/; do
        mkdir -p "$crate/src"
        touch "$crate/src/lib.rs"
      done
      echo 'fn main() {}' > crates/server/src/main.rs
    '';
    postConfigure = "";
    # Without the empty crates: all sources are of 1970, Cargo would take
    # these for up to date.
    installPhase = ''
      runHook preInstall
      find target -depth \( -name 'texel-*' -o -name 'texel_*' -o -name 'libtexel_*' \) -exec rm -r {} +
      rm -rf target/*/release-tmp
      mkdir $out
      tar -c target | zstd -T0 -9 --long=27 -q -o $out/target.tar.zst
      runHook postInstall
    '';
    dontFixup = true;
  };

  library =
    (makeRustPlatform {
      cargo = rustToolchain;
      rustc = rustToolchain;
    }).buildRustPackage
      {
        pname = "texel-app";
        inherit version;
        src = lib.fileset.toSource {
          inherit root;
          fileset = lib.fileset.unions [
            ../Cargo.toml
            ../Cargo.lock
            ../crates
          ];
        };
        cargoLock.lockFile = ../Cargo.lock;
        nativeBuildInputs = [
          cmake
          pkg-config
          zstd
        ];
        dontUseCmakeConfigure = true;
        # The copy of the crates' sources is dated now, after what was
        # compiled from it: build scripts would all run again.
        prePatch = ''
          find "$cargoDepsCopy" -exec touch -h -d @1 {} +
        '';
        postConfigure = "zstd -dc ${dependencies}/target.tar.zst | tar -x";
        # Its own TLS library, inside: a static library carries none along.
        preBuild = "unset AWS_LC_SYS_USE_SYSTEM";
        # The tests are not optimised across crates, as what is installed is:
        # linking them took longer than all the rest.
        preCheck = ''
          unset AWS_LC_SYS_USE_SYSTEM
          export CARGO_PROFILE_RELEASE_LTO=off CARGO_PROFILE_RELEASE_CODEGEN_UNITS=16
        '';
        buildInputs = [ sdl3 ];
        # The HTTP client wants certificates, even in tests that use none.
        nativeCheckInputs = [ cacert ];
        buildAndTestSubdir = "crates/desktop-ffi";
        cargoTestFlags = [
          "-p"
          "texel-desktop"
          "-p"
          "texel-desktop-ffi"
        ];
        # Its symbols are the application's to strip.
        dontStrip = true;
        meta = meta // {
          description = "The desktop application without its interface";
        };
      };
in
stdenv.mkDerivation {
  pname = "texel-desktop";
  inherit version;
  src = lib.fileset.toSource {
    inherit root;
    fileset = lib.fileset.unions [
      ../desktop/kde
      ../crates/desktop-ffi/include
    ];
  };
  cmakeDir = "../desktop/kde";

  nativeBuildInputs = [
    cmake
    ninja
    pkg-config
    kdePackages.extra-cmake-modules
    kdePackages.wrapQtAppsHook
    wayland-scanner
  ];
  buildInputs = [
    sdl3
    wayland
    wayland-protocols
  ]
  ++ (with kdePackages; [
    kcoreaddons
    kcrash
    kdbusaddons
    kguiaddons
    ki18n
    kiconthemes
    kirigami
    kirigami-addons
    kwindowsystem
    qqc2-desktop-style
    qtbase
    qtdeclarative
    qtsvg
    qtwayland
  ]);
  cmakeFlags = [
    (lib.cmakeFeature "TEXEL_LIBRARY" "${library}/lib/libtexel_app.a")
    (lib.cmakeFeature "TEXEL_VERSION" version)
    (lib.cmakeFeature "TEXEL_COMMIT" commit)
  ];
  # wgpu loads the Vulkan loader at run time: the drivers come from the
  # system (hardware.graphics).
  qtWrapperArgs = [ "--prefix LD_LIBRARY_PATH : ${lib.makeLibraryPath [ vulkan-loader ]}" ];

  passthru = { inherit library dependencies; };
  meta = meta // {
    description = "Play your PlayStation, NES, Super Nintendo and Game Boy games";
    mainProgram = "texel-desktop";
  };
}
