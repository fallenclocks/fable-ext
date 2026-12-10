-- Tier 2 sandboxed Lua 5.4 entrypoint for 'lua-npc-inspector'
-- Uses only the sandboxed `fablex.*` API (zero io/os/debug globals).

local MOD_VERSION <const> = "0.1.0"

local settlement_id = fablex.config.get("target_settlement", "bowerstone")
local tracked_npc = fablex.config.get("tracked_npc_id", "npc_blacksmith_bowerstone")
local tracked_flag = fablex.config.get("tracked_memory_flag", "greeted_hero")
local log_menus = fablex.config.get("log_menu_transitions", true)

fablex.log.info(string.format(
  "[%s] starting v%s (settlement=%s, npc=%s)",
  fablex.mod.id,
  MOD_VERSION,
  tostring(settlement_id),
  tostring(tracked_npc)
))

--- Safely inspects NPC social and UI domain state when those 0.x-experimental domains are active.
local function inspect_npc_and_ui_state(reason)
  local npc_social = fablex.domains and fablex.domains.npc_social or nil
  if npc_social and fablex.mod.has_domain("npc_social") then
    local rep = npc_social.get_settlement_reputation(settlement_id)
    local flag_val = npc_social.get_memory_flag(tracked_npc, tracked_flag)
    fablex.log.info(string.format(
      "[%s] (%s) settlement=%s rep=%.2f npc=%s flag[%s]=%s",
      fablex.mod.id,
      reason,
      tostring(settlement_id),
      rep or 0.0,
      tostring(tracked_npc),
      tostring(tracked_flag),
      tostring(flag_val)
    ))
  else
    fablex.log.warn(string.format(
      "[%s] npc_social domain unavailable on this build; skipping NPC inspection",
      fablex.mod.id
    ))
  end

  local ui = fablex.domains and fablex.domains.ui or nil
  if ui and fablex.mod.has_domain("ui") then
    local overlay_active = ui.is_overlay_enabled()
    fablex.log.debug(string.format(
      "[%s] (%s) ui.overlay_enabled=%s",
      fablex.mod.id,
      reason,
      tostring(overlay_active)
    ))
  else
    fablex.log.warn(string.format(
      "[%s] ui domain unavailable on this build; skipping UI state check",
      fablex.mod.id
    ))
  end
end

-- Subscribe to inter-mod diagnostic queries via fablex.events.
fablex.events.on("npc_inspector:ping", function(payload, _topic)
  local reason = "event"
  if type(payload) == "table" and type(payload.reason) == "string" then
    reason = payload.reason
  end
  inspect_npc_and_ui_state(reason)
  fablex.events.emit("npc_inspector:pong", {
    mod_id = fablex.mod.id,
    version = fablex.mod.version,
    npc_social_available = fablex.mod.has_domain("npc_social"),
    ui_available = fablex.mod.has_domain("ui"),
  })
end)

-- Register world_ready lifecycle hook via fablex.hooks.on.
fablex.hooks.on("world_ready", function(_ctx)
  inspect_npc_and_ui_state("world_ready")
  return "continue"
end)

-- Attach optional domain listeners when available.
if fablex.domains and fablex.domains.npc_social then
  fablex.domains.npc_social.on_relationship_change(function(ev)
    fablex.log.debug(string.format(
      "[%s] relationship change: npc=%s kind=%s delta=%.2f current=%.2f",
      fablex.mod.id,
      ev.npc_id,
      ev.relation_kind,
      ev.affinity_delta,
      ev.current_affinity
    ))
    return "continue"
  end)
end

if log_menus and fablex.domains and fablex.domains.ui then
  fablex.domains.ui.on_menu_event(function(ev)
    fablex.log.debug(string.format(
      "[%s] menu event: id=%s kind=%s",
      fablex.mod.id,
      ev.menu_id,
      ev.kind
    ))
  end)
end
