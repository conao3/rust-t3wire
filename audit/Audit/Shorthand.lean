import Leanassay
import LeanRustGen.Embed.t3wire.he48eeb1c4dd3db76.model

open Plausible

/-- Short texts in which the syntax characters are as common as letters. -/
instance (priority := high) : Arbitrary String where
  arbitrary := do
    let size ← Gen.choose Nat 0 6 (by omega)
    let chars ← (List.range size.val).mapM fun _ => do
      let index ← Gen.choose Nat 0 5 (by omega)
      pure (['a', 'b', ',', '=', '\\', 'é'].getD index.val 'a')
    pure (String.ofList chars)

#assay model.parseShorthand using model.parse_render_keyed model.parse_canonical
#assay model.renderShorthand using model.parse_render_keyed model.parse_canonical
#assay model.step using model.parse_render_keyed model.parse_canonical
#assay model.run using model.parse_render_keyed
#assay model.finish using model.parse_render_keyed model.parse_canonical
#assay model.isSpecial using model.parse_render_keyed model.parse_canonical
#assay model.escapeChar using model.parse_render_keyed model.parse_canonical
#assay model.escape using model.parse_render_keyed model.parse_canonical
#assay model.renderEntry using model.parse_render_keyed model.parse_canonical
