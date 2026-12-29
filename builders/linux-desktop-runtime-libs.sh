#!/usr/bin/env bash

wunder_linux_is_glibc_runtime_library() {
  case "${1##*/}" in
    libc.so.*|libm.so.*|libmvec.so.*|libpthread.so.*|libdl.so.*|librt.so.*|libanl.so.*|libresolv.so.*|libnsl.so.*|libnss_*.so.*|libutil.so.*|libBrokenLocale.so.*|libthread_db.so.*|libc_malloc_debug.so.*|ld-linux-*|ld-2.*.so) return 0 ;;
    *) return 1 ;;
  esac
}
