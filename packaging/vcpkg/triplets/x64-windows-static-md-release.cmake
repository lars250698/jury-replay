# Static libraries with the C runtime as a DLL (/MD), like Rust programs
# use; release only, since nothing links vcpkg's debug builds, which would
# double the build time (packaging/vcpkg-ffmpeg.ps1).
set(VCPKG_TARGET_ARCHITECTURE x64)
set(VCPKG_CRT_LINKAGE dynamic)
set(VCPKG_LIBRARY_LINKAGE static)
set(VCPKG_BUILD_TYPE release)
