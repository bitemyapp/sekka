# Sourced by Signal's launcher. Read only backend metadata, never the key.
# Electron otherwise guesses from XDG_CURRENT_DESKTOP, so a profile made in
# Plasma cannot open under Aizome (which Electron calls basic_text), and a
# fresh Aizome profile falls back to basic_text instead of GNOME Keyring.

# Verify a keyring service responds on the session bus (activating it if
# needed) within the timeout. For org.freedesktop.secrets, verify Secret
# Service itself (and for a fresh profile, an unlocked default collection)
# rather than trusting an unactivated .service file or a bare Peer.Ping stub.
signal_bus_has() {
  local service="$1" recorded="${2:-1}" reply
  if [ "$service" = "org.freedesktop.secrets" ]; then
    if [ "$recorded" -eq 0 ]; then
      reply=$(@timeout@ 2 @busctl@ --user --timeout=2 get-property \
        org.freedesktop.secrets /org/freedesktop/secrets/aliases/default \
        org.freedesktop.Secret.Collection Locked 2>/dev/null) || return 1
      [ "$reply" = "b false" ]
      return
    fi
    reply=$(@timeout@ 2 @busctl@ --user --timeout=2 get-property \
      org.freedesktop.secrets /org/freedesktop/secrets \
      org.freedesktop.Secret.Service Collections 2>/dev/null) || return 1
    case "$reply" in
      "ao "*) return 0 ;;
    esac
    return 1
  fi
  @timeout@ 2 @busctl@ --user --timeout=2 call "$service" / org.freedesktop.DBus.Peer Ping >/dev/null 2>&1
}

signal_password_store() {
  local default_profile="${XDG_CONFIG_HOME:-$HOME/.config}/Signal"
  local profile="$default_profile" backend store service recorded=0

  # Match Chromium/Electron's switch parser: both -- and single - prefixes
  # with =VALUE set the switch, last occurrence wins, and empty resets default.
  # Packaged Signal clears NODE_CONFIG at startup, so inherited NODE_CONFIG
  # does not change the profile path.
  while [ "$#" -gt 0 ]; do
    case "$1" in
      --password-store|-password-store|--password-store=*|-password-store=*) return 0 ;;
      --user-data-dir=*|-user-data-dir=*)
        profile=${1#*=}
        [ -n "$profile" ] || profile=$default_profile
        ;;
      --) break ;;
    esac
    shift
  done
  [ -n "$profile" ] || return 0

  backend=gnome_libsecret
  if [ -e "$profile/config.json" ]; then
    # An older encrypted profile without backend metadata, an unknown
    # backend, or a malformed config must keep Signal's own error/recovery
    # path. Do not guess, rewrite the profile, or downgrade encryption.
    backend=$(@jq@ -er '
      if type != "object" then empty
      elif has("safeStorageBackend") then
        (.safeStorageBackend | select(type == "string") | "recorded:" + .)
      elif has("encryptedKey") then empty
      else "fresh:gnome_libsecret" end
    ' "$profile/config.json" 2>/dev/null) || return 0
    case "$backend" in
      recorded:*)
        recorded=1
        backend=${backend#recorded:}
        ;;
      fresh:*)
        backend=${backend#fresh:}
        ;;
      *) return 0 ;;
    esac
  fi
  case "$backend" in
    gnome_libsecret) store=gnome-libsecret service=org.freedesktop.secrets ;;
    kwallet) store=kwallet service=org.kde.kwalletd ;;
    kwallet5) store=kwallet5 service=org.kde.kwalletd5 ;;
    kwallet6) store=kwallet6 service=org.kde.kwalletd6 ;;
    basic_text)
      printf '%s\n' basic
      return 0
      ;;
    *) return 0 ;;
  esac
  # Electron reports a keyring it was told to use as selected even when it
  # cannot reach it, and Signal then shows a generic error that offers to
  # delete its data. For an existing recorded profile, leave the flag unset so
  # Signal names the keyring it needs; for a fresh profile, fail closed so
  # Signal cannot silently write a plaintext database key.
  if ! signal_bus_has "$service" "$recorded"; then
    if [ "$recorded" -eq 0 ]; then
      printf 'signal-desktop: Secret Service (%s) is unavailable or locked; refusing to start without keyring encryption. Unlock your keyring and retry.\n' "$service" >&2
      return 1
    fi
    return 0
  fi
  printf '%s\n' "$store"
}

if signal_store=$(signal_password_store "$@"); then
  if [ -n "$signal_store" ]; then
    set -- "--password-store=$signal_store" "$@"
  fi
else
  signal_status=$?
  unset signal_store
  unset -f signal_password_store signal_bus_has
  exit "$signal_status"
fi
unset signal_store
unset -f signal_password_store signal_bus_has
