# Pip mascot image

Iterating on a cartoon mascot of Pip (the real cat) for the mr-pip README (README is being made more fun / cat-themed). Generation is done in ChatGPT image gen, not by Claude.

**Files** (as of 2026-11-07): a reference photo of Pip, and the current best render (1254x1254 RGB, white corners outside a navy circle, so not transparent), both kept outside the repo. The README uses `assets/mr-pip.png`, cut from that render.

**Real Pip:** one eye (green-gold), with the other socket sewn shut on the viewer's left. Pale ginger/cream coat, white chest bib, white blaze by the nose, white paws, chunky and round-faced, deadpan/unimpressed stare.

**Base prompt (round 1):**
> Create a stylized portrait of the cat in the attached photo. Aim for a semi-realistic look, like a modern animated film (Pixar/Laika style) or a painted storybook illustration. It should be clearly cartoonish but still believable.
> Keep him recognizable. Match his coat colour, markings and pattern, fur length, face shape, ear shape and eye colour exactly as they are in the photo. Most of the likeness should come from the real cat. Stylize the proportions only slightly: a bit bigger head, a more expressive face, softer shapes.
> The eye. He has only one eye. In the photo the missing eye's socket is sewn shut. Don't draw the stitches or the closed socket. Cover that side with a black pirate eye patch tied with a thin strap that goes around his head and between his ears. The patch goes on the same side as the missing eye in the photo. Leave his other eye exactly as it is, bright, clear and expressive.
> Personality. He's confident, a little mischievous, and charming, a dapper rogue rather than a scary pirate. One eyebrow slightly raised, a calm, self-assured expression.
> Composition. Head and shoulders, facing the viewer at a slight three-quarter angle and centered. Use a plain solid or transparent background with no scenery. Square format. Soft, warm studio lighting with gentle rim light. Keep it clean and readable when shown small, because it will be the logo or avatar at the top of a GitHub README.
> Avoid: stitches, scars, an empty socket, gore, extra eyes, a human-like body, text, watermarks, busy backgrounds, and over-saturated or neon colours.

**Refinements Ben asked for (in order):**
1. More cartoonish; full body instead of head and shoulders; background themed on a coding-agent harness. This gave a workspace scene: monitor with agent-workflow diagrams, books, coffee mug, toy mouse, and a terminal `>_` bandana.
2. Simplify the background for the README and push toward a 3D animated mascot. This gave the current render: a navy circle backdrop with a terminal icon, the `>_` bandana and the patch on the correct side. Ben likes this direction.

**Open critique (from Claude, 2026-11-07), not yet applied:**
- Too slim and kitten-like; real Pip is stocky with a broad round face and full cheeks.
- Coat too saturated orange; should be soft pale ginger.
- Smiling; Pip's deadpan, unimpressed stare is funnier and truer.
- Needs a transparent background (white corners look bad in GitHub dark mode). Fallback: Claude makes the corners transparent with PIL and downsizes.
- Suggested add-on prompt: "Make him stockier and rounder: a chunky, well-fed adult cat with a broad round face and full cheeks, not a slim or kitten-like body. His coat is a soft, pale ginger/cream-orange, not bright orange. Give him a deadpan, unimpressed, slightly grumpy expression instead of a smile. Fully transparent background outside the circle."
- The image tool also suggested exaggerating the face and body proportions further while keeping his real markings.

**Making the README asset:** `python3 scripts/mascot_cutout.py <render.png> cut.png`, then resize to 512px into `assets/mr-pip.png`. It needs only Pillow. The script floods the white background from the corners and runs a colour-to-alpha pass over the fringe and the floor shadow. Its floor band (`y > 1100`) is specific to the current render, so re-check it for a new one. Ask the image tool for a transparent background and the script isn't needed at all.
