# Builds for musl Linux with a plain Clang and LLD, on any host.
# MUSL_ARCH is x86_64 or aarch64, and MUSL_SYSROOT is what sysroot.sh makes for it.
set(CMAKE_SYSTEM_NAME Linux)
set(CMAKE_SYSTEM_PROCESSOR $ENV{MUSL_ARCH})
set(CMAKE_SYSROOT $ENV{MUSL_SYSROOT})

foreach(language C CXX ASM)
  set(CMAKE_${language}_COMPILER_TARGET $ENV{MUSL_ARCH}-alpine-linux-musl)
endforeach()
set(CMAKE_C_COMPILER clang)
set(CMAKE_CXX_COMPILER clang++)
set(CMAKE_ASM_COMPILER clang)
find_program(CMAKE_AR llvm-ar REQUIRED)
find_program(CMAKE_RANLIB llvm-ranlib REQUIRED)
set(CMAKE_EXE_LINKER_FLAGS_INIT "-fuse-ld=lld -static")

set(CMAKE_FIND_ROOT_PATH_MODE_PROGRAM NEVER)
set(CMAKE_FIND_ROOT_PATH_MODE_LIBRARY ONLY)
set(CMAKE_FIND_ROOT_PATH_MODE_INCLUDE ONLY)
