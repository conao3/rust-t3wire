import Leanassay
import LeanRustGen.Embed.t3wire.h016defdf85b98ea9.model

set_option assay.maxSize 40000 in
#assay model.nextBackoffMs using model.nextBackoffMs_bounds model.nextBackoffMs_from_floor model.nextBackoffMs_grows_by_half model.nextBackoffMs_reaches_cap
set_option assay.maxSize 40000 in
#assay model.clampBackoff using model.nextBackoffMs_from_floor model.nextBackoffMs_grows_by_half model.nextBackoffMs_reaches_cap
#assay model.parseDecision using model.parseDecision_wire
#assay model.decisionWire using model.parseDecision_wire
