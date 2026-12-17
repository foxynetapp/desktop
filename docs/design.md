# Design

How Foxy's interface is meant to look and behave. A change that goes against one of these rules needs a reason
strong enough to change the rule.

## Everyone is a power user

There is no simple mode and no advanced mode. Every setting the engines support is reachable, organised so the
common ones come first, and searchable from the command palette (Ctrl+K by default). People who never open the editor still get
good defaults from the core library.

No raw JSON editors: every field is typed (a toggle, a number with its range, a select, a list), so a mistake is
caught where it is made and explained in words.

## One panel

The window is a fixed 400×800 panel: a narrow column, so the app works the same everywhere and fits beside other
windows. Anything that doesn't fit the main screen opens as a sheet over it (servers, add, editor, settings, logs,
share, speed test), never a second window. Closing the window hides it to the tray. The tray menu (core's `tray` module) has the session's server and main
action, servers by group with Recent, Add from clipboard, speed test, logs, settings, Show/Hide and Quit.

## Liquid glass

Every surface is translucent glass over the globe: a blurred backdrop, a hairline border, a soft highlight. Glass is
never nested inside glass; inside a glass card, rows are flat. With reduced transparency (an OS setting), surfaces
become solid.

## Colour means state

- Connected is green, `#22C55E`, and only connected things are green.
- Brand orange (`#D73F00`) is the mark and the connecting state. It is never a button colour; primary buttons are a
  neutral solid.
- Errors are red and say what went wrong and what to do, in words.
- Server status from a subscription (Recommended, New, Maintenance, Unavailable) is a pill; load is a small gauge
  that turns amber past 70 % and red past 90 %.

## Accessible by default

- WCAG 2.2 AA contrast in both themes, dark and light.
- Keyboard first: every action works without a mouse, focus is always visible, Escape closes the top sheet, and
  arrow keys move through lists and radio groups.
- Every control has an accessible name, role and state (toggled, disabled, expanded).
- Reduced motion: animations become fades of a few milliseconds or none.
- Right to left: Persian mirrors the layout (chevrons, sheets, progress), keeps numbers and addresses left to right,
  and uses Persian digits where the language does.

## Privacy

No telemetry, no analytics, no crash upload. Logs stay on the machine, with addresses and secrets redacted, and
leave only when you export them. The public IP on the main screen is shown masked (`91.*.*.7`); copying it copies the whole address.
