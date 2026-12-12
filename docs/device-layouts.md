# Device Layouts

Device plugins may optionally include explicit physical layout metadata when sending a `registerDevice` event. This metadata is additive to the existing device registration payload; plugins that only send `rows`, `columns`, `encoders`, `touchpoints`, and `infobars` continue to use the legacy grid renderer.

OpenDeck currently supports `layoutVersion: 1`. Payloads with an unsupported version or invalid canvas dimensions are ignored and fall back to the legacy renderer.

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

- `canvas`: defines the logical coordinate system shared by `surfaces` and `controls`.
- `surfaces`: optional physical regions. `kind` accepts `"display"` or `"touchstrip"` (`"touchpanel"` is also accepted as a backwards-compatible alias).
- `controls`: droppable controls (`Keypad`, `Encoder`, `Infobar`) in either `"rect"` (`x`, `y`, `width`, `height`) or `"circle"` (`cx`, `cy`, `r`) shape. Optional `pixelWidth` / `pixelHeight` overrides allow non-square or mixed-resolution controls (including display-backed encoders) to declare their render resolution independently of layout size; when omitted, render resolution falls back proportionally to the referenced surface's `pixelWidth` / `pixelHeight` if set.
- `position` stability: OpenDeck keys profile slots by `(controller, position)` rather than visual `(x, y)` coordinates, so plugins upgrading from legacy grid registration to `layoutVersion: 1` preserve existing user profiles automatically as long as `position` indices remain unchanged.
