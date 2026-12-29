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
  kdePackages,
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
        ];
        dontUseCmakeConfigure = true;
        # Its own TLS library, inside: a static library carries none along.
        preBuild = "unset AWS_LC_SYS_USE_SYSTEM";
        preCheck = "unset AWS_LC_SYS_USE_SYSTEM";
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
  ];
  buildInputs = [
    sdl3
  ]
  ++ (with kdePackages; [
    kcoreaddons
    kcrash
    kdbusaddons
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
  ];
  # wgpu loads the Vulkan loader at run time: the drivers come from the
  # system (hardware.graphics).
  qtWrapperArgs = [ "--prefix LD_LIBRARY_PATH : ${lib.makeLibraryPath [ vulkan-loader ]}" ];

  passthru = { inherit library; };
  meta = meta // {
    description = "Play your PlayStation and PlayStation 2 games";
    mainProgram = "texel-desktop";
  };
}
