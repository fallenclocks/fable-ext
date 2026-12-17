-- Dev-only Canary Suite (§8.4, F-82): uses only the public FableExt Lua API.
-- Runs within the first frames after `on_world_ready`:
--   1. `hero.health.read`: reads player health and confirms a finite positive value.
--   2. `gold.adjust_round_trip`: adjusts gold by +1 via `fablex.act.adjust_gold`,
--      reads it back on the next frame, restores -1, and confirms the original balance.

local state = "idle"
local health_ok = false
local gold_before = 0
local gold_after_add = -1
local gold_restored = -1
local gold_ok = false

function on_world_ready()
    if not fablex.player.is_available() then
        fablex.log.error("canary: gameplay unavailable")
        return
    end
    local h = fablex.player.get_health()
    health_ok = (type(h) == "number") and (h == h) and (h > 0)

    gold_before = fablex.inventory.get_count("fable:gold")
    local add_out = fablex.act.adjust_gold(1, "fablex_canary:round_trip")
    if add_out.status == "accepted" then
        state = "verify_add"
    else
        fablex.log.error("canary: adjust_gold(+1) failed: " .. tostring(add_out.status))
        fablex.events.emit("fablex_canary:result", {
            hero_health_ok = health_ok,
            gold_round_trip_ok = false,
            health = h,
            gold_before = gold_before,
        })
        state = "done"
    end
end

function on_tick()
    if state == "verify_add" then
        gold_after_add = fablex.inventory.get_count("fable:gold")
        local added_ok = (gold_after_add == gold_before + 1)
        local sub_out = fablex.act.adjust_gold(-1, "fablex_canary:restore")
        if added_ok and sub_out.status == "accepted" then
            state = "verify_restore"
        else
            gold_ok = false
            fablex.events.emit("fablex_canary:result", {
                hero_health_ok = health_ok,
                gold_round_trip_ok = false,
                gold_before = gold_before,
                gold_after_add = gold_after_add,
            })
            state = "done"
        end
    elseif state == "verify_restore" then
        gold_restored = fablex.inventory.get_count("fable:gold")
        gold_ok = (gold_restored == gold_before)
        fablex.events.emit("fablex_canary:result", {
            hero_health_ok = health_ok,
            gold_round_trip_ok = gold_ok,
            gold_before = gold_before,
            gold_after_add = gold_after_add,
            gold_restored = gold_restored,
        })
        fablex.log.info(
            "canary_result hero.health.read="
                .. tostring(health_ok)
                .. " gold.adjust_round_trip="
                .. tostring(gold_ok)
        )
        state = "done"
    end
end
