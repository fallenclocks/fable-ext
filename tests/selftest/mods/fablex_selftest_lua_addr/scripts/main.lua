-- FableExt in-game self-test: resolves the stand-in address-library ID from Lua.
local addr, err = fablex.addr.resolve_id("selftest.entry_by_offset")
local ok = addr ~= nil and addr ~= 0
fablex.events.emit("fablex.selftest.result", {
  id = "lua.addr",
  status = ok and "PASS" or "FAIL",
  detail = ok and "resolved" or tostring(err),
})
