# Controller profiles for Chanoma

**Proposed follow-up to [PR #550](https://github.com/bitemyapp/sekka/pull/550).**
See [Chanoma's controller notes](chanoma.md#controllers) for today's behaviour.

## What a grown-up can do

Open **Settings › Controllers › Advanced** and tell Chanoma how to treat a
kind of controller. A profile has a name, conditions that identify the
controllers it applies to, and settings to use when they match. The same
profile can apply to two identical pads at once, a replacement pad next
week, or one model in both USB and Bluetooth modes.

For example, a household uses the bottom button to confirm on most pads.
They want the right-hand A on their SN30 Pros, even in XInput mode.
Choosing a connected pad gives them a starting point for a rule like this.

```text
Controllers › Advanced › SN30 Pro

Match all of
  Input name             matches   8BitDo SN30 Pro*
  Add condition
  Add another way to match

Settings
  Button labels                    Nintendo
  The button that says yes         As printed
  Vibrate when ready               Off

Preview
  Player 1 · SN30 Pro              A right confirms · B bottom goes back
  Player 2 · Ultimate 2C Wireless   No match · keeps household settings

  Test buttons                     Save                    Cancel
```

A brand name alone doesn't tell Chanoma where A is printed. The preview
shows why one pad changes and the other keeps its settings.

## Advanced menu

Keep pairing, the household confirm choice and each pad's usual settings
where they are. Put **Advanced** at the end of Controllers, available even
with no pad connected. It uses the existing grown-up access and idle lock.

1. **Profiles** lists rules in priority order. Each row shows its name,
   whether it is enabled and how many connected pads use it. **New profile**
   offers **Start with a controller** or **Start empty**. An existing profile
   can be edited, duplicated, enabled, disabled, moved up or down, or deleted
   with confirmation. Give duplicates a new ID.
2. **Start with a controller** shows the facts reported by each pad. Suggest
   vendor and product when both are known. Show if other pads share them.
   Let the user select or remove fields, copy a literal name, or turn it
   into a pattern. Never copy a serial number or Bluetooth address into a rule.
3. **Match** offers a field picker and an editor appropriate to the field.
   Use choices for transport and capabilities, a hex keypad for IDs, and
   the on-screen keyboard for names and patterns. **Add condition** narrows
   a group. **Add another way to match** adds an alternative group, useful
   when one model reports different identifiers over USB and Bluetooth.
4. **Preview** shows the result of saving the draft at its current position.
   For each pad show the matching group or first failed condition, the
   winning profile, and the old and proposed values with their sources.
   Distinguish *No match*, *Waiting for Bluetooth name* and *Matched, but
   an earlier profile wins*. Also show the active profile on each pad's
   ordinary settings page, with a shortcut to inspect it.
5. **Test buttons** highlights the proposed confirm and back positions as
   the user presses them. Keep navigation on the saved bindings throughout
   editing. Consume test presses and return on Home, Escape or a short
   countdown. No test press reaches another screen or a game.
6. **Save** validates, persists and then applies the draft. Show the new
   confirm and back positions. **Cancel** discards it. Back from a changed
   draft asks whether to discard. Home and idle relock close the editor
   without saving. A disconnect removes the pad from preview and leaves
   the draft editable. A valid profile with no current matches can be saved.

All operations, including reordering and recovery, must work with a D-pad
and buttons alone. Keep keyboard and pointer access. Preserve focus by
profile ID or live connection ID across updates. Never use the current
row number to identify a pad or rule after the list changes.

## Typed controller characteristics

Keep three things separate. The hardware reports facts, the user writes
conditions over those facts, and Chanoma resolves settings for each live
connection. A profile can change the labels Chanoma shows without changing
what the device reported.

[The evdev reader](../crates/aizome-gamepad/src/evdev.rs) already has
`InputId` and `Caps`. Keep the kernel ABI structures intact. Convert them
once at the boundary to a typed `ControllerFacts` value and carry it in
[the gamepad event](../crates/aizome-gamepad/src/lib.rs). Chanoma adds
Bluetooth facts when it can associate them with that connection.

| Fact | Proposed Rust representation | Allowed condition |
| --- | --- | --- |
| Transport | `Transport` with variants `Usb`, `Bluetooth` and `Other(BusId)` | Exact transport or bus ID |
| Vendor, product, device version | Separate `VendorId(u16)`, `ProductId(u16)`, `DeviceVersion(u16)` | Exact value per field |
| SDL GUID | `SdlGuid([u8; 16])` | Exact GUID, including bus and version |
| Driver | `DriverName` with known variants and an unknown-name case | Exact kernel driver name |
| Input name | `InputName` from evdev | Literal or wildcard pattern |
| Bluetooth name | Optional `BluetoothName` from BlueZ's device-reported `Name` | Literal or wildcard pattern |
| Physical capabilities | A set of typed capabilities such as `Rumble`, `DPad`, `LeftStick` | Present or absent, derived from raw capabilities |

Use optional values for missing facts. Preserve unknown bus numbers and
driver names. Use the bus reported by Linux, so a wireless pad connected
via a USB receiver can match a USB rule. Derive the GUID
with [the existing SDL encoding](../crates/aizome-gamepad/src/mapping.rs).
Validate IDs at the input and file boundaries. Display four hex digits
for each 16-bit ID and 32 for a GUID. Keep typed values through matching.

Keep `ConnectionId`, `PlayerSlot` and `ProfileId` distinct. A connection
ID lasts until disconnect, a slot can change, and a profile ID survives
edits and reordering. None identifies a model. Exclude those values,
battery, RSSI, current labels and mapped buttons from match conditions.

Preserve the original input name when BlueZ supplies a better display
name. [The Bluetooth snapshot](../crates/aizome-sys/src/bluetooth/mod.rs)
currently prefers `Alias` for display. Expose the reported `Name` separately
and use it for matching only on an unambiguous address association with
the pad's `uniq`. A renamed alias, generic placeholder or address fallback
mustn't silently change a name rule. Keep the address local to association.

## Matching and precedence

Represent each profile as a stable ID, display name, enabled flag, ordered
list of condition groups and typed settings. Use variants such as
`Condition::Vendor(VendorId)` and `Condition::InputName(NamePattern)` so
an operator for names cannot be applied to a number.

- Every condition in a group must match. Any matching group selects the
  profile. A missing fact never satisfies a condition, including *absent*.
  A pending group cannot block a later match. Re-evaluate when facts arrive.
- Names match the whole trimmed value, ignoring ASCII case. Literal mode
  treats every character literally. In pattern mode `*` matches zero or
  more characters, `?` matches one Unicode scalar, and backslash escapes
  either wildcard or itself. Reject dangling and unknown escapes. Compile
  once on load or edit and use a bounded matcher without recursive backtracking.
- Require a nonblank profile name, at least one group and at least one
  setting. Reject empty groups, invalid IDs, repeated fields in one group,
  blank patterns and patterns consisting only of wildcards. Warn before saving
  a broad group such as *Transport is Bluetooth*.
- **First enabled match wins** in displayed order. Use that profile alone.
  Omitted settings inherit Chanoma's normal behaviour. Lower profiles never
  fill gaps. New profiles start at the bottom so they cannot unexpectedly
  replace an existing match. Disabling, deleting or moving a rule previews
  the newly winning rule before committing.

### Settings for the first version

| Setting | Choices and effect |
| --- | --- |
| Button labels | Inherit, Nintendo, Xbox, PlayStation or Positions. A manual per-GUID choice wins, then the profile, then built-in detection. Selecting Auto on the existing pad page removes its manual choice. |
| The button that says yes | Inherit, As printed, Bottom button or Right button. Inherit uses the household choice. As printed explicitly follows the resolved labels, even if the household forces a side. Back is always the other button. |
| Vibrate when ready | Inherit, On or Off. Controls Chanoma's pulse when a controller becomes ready on the pairing screen, subject to rumble support. Leave explicit Buzz, Test vibration and game rumble alone. |

Reuse [`ButtonLabels`](../apps/chanoma/src/rules.rs) and `Confirm` in
the resolver. Resolve labels first. With *As printed*, Nintendo confirms
on the right and all other layouts confirm at the bottom. A profile's
*Inherit* is a missing value, distinct from an explicit `Confirm::Auto`.
Show the source of each effective value so a manual override is visible.

This first version leaves raw remaps in the existing per-GUID editor.
Keep the [saved layout](../apps/chanoma/src/app/state.rs), SDL database,
then Linux fallback order. A name pattern alone cannot guarantee two
pads share physical input codes. Keep player assignment, LED protocols,
Bluetooth discovery, pairing and trust, the login screen and system
configuration independent of these user preferences.

## Storage and example

Use a versioned, per-account file at
`$XDG_CONFIG_HOME/aizome/chanoma-controller-profiles.json`. Keep the
array in priority order. Use a unique positive integer for each profile ID
and lowercase hex for hardware IDs. Omit inherited settings. This example
groups two transport modes under one profile, followed by a broader rule.

```json
{
  "version": 1,
  "profiles": [
    {
      "id": 1,
      "name": "Ultimate 2C Wireless",
      "enabled": true,
      "match_any": [
        { "transport": "usb", "vendor": "2dc8", "product": "310a" },
        { "transport": "bluetooth", "vendor": "2dc8", "product": "301b" }
      ],
      "settings": { "labels": "xbox", "confirm": "auto" }
    },
    {
      "id": 2,
      "name": "Quiet Bluetooth pads",
      "enabled": true,
      "match_any": [
        { "transport": "bluetooth", "bluetooth_name": { "glob": "8BitDo *" } }
      ],
      "settings": { "vibrate_when_ready": false }
    }
  ]
}
```

A Bluetooth Ultimate 2C Wireless that satisfies both rules uses profile 1
and inherits normal vibration. To silence it too, set vibration to Off
in profile 1. Another Bluetooth pad named `8BitDo SN30 Pro` uses profile 2
and retains its usual labels and confirm choice.

Use [`read_kept` and `write_kept`](../apps/chanoma/src/store.rs). Missing
means no profiles. Validate the whole file, including version, unique IDs,
known fields and enum values, before applying it. Ignoring an unknown
condition could silently broaden a match. For an unreadable or newer file,
keep the last good rules in memory, or use no profiles on first load.
Explain the problem in Advanced. Offer **Retry** and **Reset profiles**.
Reset requires confirmation and a successful backup of the unreadable
file before replacement. A failed write keeps the draft and previous
active settings. Leave `chanoma.json`, its PIN and household rules, and
`controllers.json` untouched.

## Runtime integration

- Put the editor in [grown-up settings](../apps/chanoma/src/app/grownups.rs).
  Use one pure resolver for preview and runtime. Return the winning ID,
  matching group, effective settings and a source for each value. Keep
  profile parsing and decisions in Chanoma. The shared gamepad crate
  supplies facts and stays usable by the greeter.
- Cache the result per connection. Resolve on connect, reconnect, relevant
  fact changes, profile edits and changes to household or model settings.
  Clear it on disconnect. Ignore stale replies for a previous connection.
  A late Bluetooth name can change the winner. Apply changes once held
  buttons are released, refresh hints together, and never replay a ready
  pulse. Slot swaps and battery samples must not change the winner.
- [Input handling](../apps/chanoma/src/app/mod.rs) currently takes a
  `Family` in several places. Two Xbox-labelled pads can have different
  confirm choices. Route actions by the sending connection and draw hints
  for the pad in hand. Use the same result in menus, search, the keyboard,
  browser controls, reset and PIN Done/Delete. Preserve PIN digit positions
  and chords, Home, keyboard escape, raw setup and the input games read.

## Acceptance checks for the follow-up

1. With no profiles, existing controller, PIN, game and greeter tests pass
   unchanged. Opening Advanced creates no file.
2. Unit tests cover hex and GUID parsing, literal and escaped wildcards,
   missing values, group logic, disabled rules and deterministic reordering.
   Round-trip the example. Verify both transport modes and the overlap.
3. In the [Chanoma harness](../apps/chanoma/tests/chanoma.rs), create,
   test, save, reopen, edit, move, disable and delete using a controller
   alone. Check cancellation, idle relock, disconnect while editing,
   read-only storage, malformed JSON and an unsupported version.
4. Exercise two simultaneous pads of the same family with different
   confirm choices. Alternate input, swap slots, disconnect and reconnect.
   Check hints, active actions and manual label precedence. Deliver a
   Bluetooth name while a button is down and verify a single action.
5. Before release, try two physical pads and one controller in two modes.
   Compare the reported facts, preview and actual controls after reconnect.
   Record hardware results separately from automated checks.
