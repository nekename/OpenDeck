# Device Layouts

Device plugins may optionally include explicit physical layout metadata when sending a `registerDevice` event. This metadata is additive to the existing device registration payload; plugins that only send `rows`, `columns`, `encoders`, `touchpoints`, and `infobars` continue to use the legacy grid renderer.

OpenDeck currently supports `layoutVersion: 1`. `layoutVersion` is checked before decoding `layout`, so payloads with an unsupported/future version, a malformed `layout` object, or invalid canvas dimensions are ignored and fall back to the legacy renderer without rejecting device registration.

```json
{
	"event": "registerDevice",
	"payload": {
		"id": "dev-example-001",
		"name": "Example Deck",
		"rows": 2,
		"columns": 5,
		"encoders": 4,
		"touchpoints": 0,
		"infobars": 0,
		"type": 7,
		"layoutVersion": 1,
		"layout": {
			"canvas": { "width": 800, "height": 480, "unit": "px" },
			"surfaces": [
				{
					"id": "keys",
					"kind": "display",
					"x": 0,
					"y": 0,
					"width": 800,
					"height": 320,
					"pixelWidth": 800,
					"pixelHeight": 320
				},
				{
					"id": "touchstrip",
					"kind": "touchstrip",
					"x": 0,
					"y": 344,
					"width": 800,
					"height": 130,
					"pixelWidth": 800,
					"pixelHeight": 130
				}
			],
			"controls": [
				{
					"controller": "Keypad",
					"position": 0,
					"shape": "rect",
					"x": 32,
					"y": 24,
					"width": 112,
					"height": 112,
					"pixelWidth": 112,
					"pixelHeight": 112,
					"surface": "keys"
				},
				{
					"controller": "Encoder",
					"position": 0,
					"shape": "rect",
					"x": 0,
					"y": 344,
					"width": 200,
					"height": 130,
					"pixelWidth": 200,
					"pixelHeight": 100,
					"surface": "touchstrip"
				}
			]
		}
	}
}
```

## Schema notes

- `canvas`: defines the logical coordinate system shared by `surfaces` and `controls`. In `layoutVersion: 1`, coordinates and sizes are rendered in logical CSS pixel space (`"px"` recommended) and scaled down to fit the viewport when larger than the window (never upscaled above `1x`).
- `surfaces`: optional physical regions. Each surface must have a non-empty unique `id`, positive `width`/`height`, and fit within `(0..canvas.width, 0..canvas.height)`; invalid or duplicate surfaces are ignored. `kind` accepts `"display"` or `"touchstrip"` (`"touchpanel"` is also accepted as a backwards-compatible alias).
- `controls`: droppable controls (`Keypad`, `Encoder`, `Infobar`) in either `"rect"` (`x`, `y`, `width`, `height`) or `"circle"` (`cx`, `cy`, `r`) shape. Each control must have positive dimensions, fit within `(0..canvas.width, 0..canvas.height)` (including `cx >= r` and `cy >= r` for circles), and reference a position within the device's declared slot counts (`rows * columns + touchpoints` for `Keypad`, `encoders` for `Encoder`, `infobars` for `Infobar`); out-of-bounds, out-of-canvas, zero-sized, unsupported, or duplicate `(controller, position)` entries are ignored, and layouts with no remaining valid controls fall back to the legacy renderer. Optional `surface` references must match a valid `surfaces[].id` (existence is validated rather than strict geometric containment inside the surface rect); unresolved references are cleared and the control renders without a surface association.
- `pixelWidth` / `pixelHeight`: optional render-resolution overrides on a control (falling back proportionally to the referenced surface's `pixelWidth` / `pixelHeight` when omitted) so non-square or mixed-resolution `Keypad` and `Infobar` controls can render at their native aspect ratio independently of layout display size. Note that `Encoder` `setImage` payloads currently still pass through OpenDeck's backend encoder layout renderer (200×100).
- `position` stability & dynamic updates: OpenDeck keys profile slots by `(controller, position)` rather than visual `(x, y)` coordinates, so plugins upgrading from legacy grid registration to `layoutVersion: 1` preserve existing user profiles automatically as long as `position` indices remain unchanged. Re-sending `registerDevice` for an existing device ID updates the layout live and expands cached profile slot arrays if slot counts increase without discarding existing actions.
