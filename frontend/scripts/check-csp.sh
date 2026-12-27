#!/bin/sh
# Fails when a wasm core's glue makes JavaScript functions out of text
# (js_sys's Function::default, new_no_args, new_with_args): the server's
# Content-Security-Policy has no 'unsafe-eval', and the browser would refuse.
#
#   check-csp.sh [directory]    default: src/wasm
if grep -nE '__wbg_new_(no|with)_args' "${1:-src/wasm}"/*.js; then
  echo "a wasm core compiles JavaScript from text: the page's policy forbids it" >&2
  exit 1
fi
