-- vi-bench M0 scene script (VISE Luau).
--
-- Ctrl+F8        run the scene list now (Ctrl+F8 again stops it)
-- Ctrl+F9        save the current view as the "indoor" spot (walk into a room first, look at it)
-- Ctrl+Shift+F9  forget the saved indoor spot
-- Ctrl+F10       save the current view as the "busy" spot (a crowded place, framed as you like)
-- Ctrl+Shift+F10 forget the saved busy spot
-- All of it only in a game that vi-bench started: the agent plugin says so ("vibench.session"). Anywhere else the
-- script does nothing, because the scenes would play on the player's own save.
-- Without keys:  capture_m0.py --start rewrites the AUTORUN_TOKEN line below; VISE reloads the script
--                and it starts one run as soon as the player is in the world (once per token).
--
-- A run plays SCENES in order. Each scene:
--   1. moves the player to its spot (frozen, hidden), sets and pauses the clock, sets and freezes the
--      weather, streams the area in, and places a script camera: above the nearest main road and
--      looking along it, or the saved view for spots taken with Ctrl+F9;
--   2. measures its phases. A phase is a crowd level plus a speed:
--        populated  people and traffic as the game makes them
--        empty      spawns blocked and the area cleared
--      and "_slow" runs the same crowd at time scale MIN_TIME_SCALE (re-applied every frame), which
--      nearly freezes movement: the least noisy measurement of that scene.
-- Every phase start and end is written to this script's storage file (<scripts>\.data\vibench_m0.json),
-- which capture_m0.py watches to cut the PresentMon capture. Phases are named "<scene>.<phase>".
--
-- VISE saves storage by replacing the file; a reader that holds the file open can make that fail, and
-- VISE then drops the write. Every write here goes through persist(), which retries on later ticks.

local NAME = "vibench_m0"

-- Raise it when a scene changes so that its numbers no longer compare with older results (bench.py stores it):
-- 1 = until 2026-12-14; 2 = city_walk for city_drive, street_crowd measured 30 s;
-- 3 = the busy street is filled in a Quick run too (it had next to no people there; the other sets are unchanged);
-- 4 = the long set is the reference: a scene plays the same way in every set. The street is filled on arrival and
--     measured 30 s everywhere, the storm gets the same time to fill, one fixed dry weather, no traffic made at all
--     in the fast drive and its whole route planned before it starts.
local SCENES_VERSION = 4

local AUTORUN_TOKEN: string? = nil -- vibench:autorun (rewritten by capture_m0.py --start; keep on one line)
-- "<spot>:<token>" saves the current view as that spot (busy, boat, indoor; busyadd adds a numbered
-- busy view; "busyadd:<label>:<token>" gives it a label such as cars or people) once per token, without
-- keys (Ctrl is held down in some noclip modes). Rewrite this line in the installed copy; VISE reloads it.
local SAVESPOT_TOKEN: string? = nil -- vibench:savespot (keep on one line)

local CFG = {
    load_radius = 200.0,           -- LOAD_SCENE sphere radius (m)
    load_timeout_s = 25,
    -- streaming the camera's own view in: the game doesn't always report it loaded (the water view sat out
    -- the full 25 s on 2026-12-14 while its frames were steady after 0.5 s), so a short cap, then go on
    view_load_timeout_s = 6,
    clear_radius = 2000.0,         -- CLEAR_AREA radius (m); the road view can reach far
    clear_every_s = 2.0,           -- while settling into "empty", clear again this often (never while measuring)
    -- Waits, from the frame times of two long runs (2026-12-14): an empty phase is at its level the moment
    -- the area is cleared (settled from 0.0 s, 0.1-0.2 % drift inside the phase), indoor and water views
    -- within 0.5-1.8 s; the busy street needs about 19 s after arriving for its crowd (fill_s).
    clear_s = 4,                   -- keep clearing this long before the first "empty" phase
    settle_s = 4,                  -- wait after each change before measuring
    slow_settle_s = 2,             -- wait after slowing time down
    measure_s = 15,                -- length of each measured phase (short runs 3-5 min, long 5-10 min)
    min_time_scale = 0.05,         -- never 0: VISE notes that 0 locks the game's time-scale state
    weather_build_s = 12,
    -- steady frames before measuring: no frame over `ratio` x the median for `window_s`. Catches shaders
    -- or pipelines still compiling on any runner and GPU. Waits up to start_max_s before the first scene
    -- and scene_max_s in each scene, then goes on (and logs it).
    steady = { window_s = 4.0, ratio = 2.5, start_max_s = 180, scene_max_s = 15 },          -- wet weather: let rain and clouds build before the weather is frozen
    -- the player's car in a drive: the first of these that the game has
    veh_models = { "banshee", "cheetah", "comet2", "dominator", "infernus", "cheetah2" },
    -- drive: the player drives (TASK_VEHICLE_DRIVE_TO_COORD: the game's driving AI and car physics) at
    -- `speed` m/s to the end of a road-node route walked `route_m` ahead (at least `min_route_m`, else the
    -- check fails); within `reroute_m` of it a new route continues from where the car is, so it never
    -- slows down to arrive. style 786988: swerves around cars, ignores lights, may use the oncoming lane;
    -- driver ability and aggressiveness at maximum. A script camera hangs behind the car (cam_back m back,
    -- cam_up m up), as the game's own chase camera. Measured after a rolling start of `lead_s`.
    -- The second leg (up to `plan_m`) is planned before the start too: looking for a route takes hundreds of calls
    -- in one frame, which would land in the measured part.
    drive = { speed = 40.0, lead_s = 5, measure_s = 30, step_m = 20.0, route_m = 1500.0, plan_m = 2600.0, min_route_m = 300.0,
              reroute_m = 150.0, style = 786988, power = 1.8,
              cam_back = 7.5, cam_up = 2.4, cam_look = 4.0, cam_fov = 55.0,
              slow_ms = 2.0 }, -- slower than this counts as held up (in the `.speed` check)
    fov_fallback = 50.0,
    -- screenshot (report set): the checklist is hidden this long, the marker sent this far into it
    shot = { hide_s = 3.0, lead_s = 0.5 },
    -- read back after a scene is set up: farther off than this, the scene isn't what its name says
    near = { player_m = 25.0, cam_m = 2.0, cam_deg = 3.0 },
    -- walk: the camera goes at `speed` m/s along the street, `side` m to the right of the road's nodes, `eye` m
    -- above the road, looking ahead. The path has a point every `grid` m, smoothed over `smooth_m` each way. It hangs on the hidden
    -- character, who is moved along (so the game streams and fills the street around it).
    walk = { speed = 3.0, grid = 1.0, route_m = 300.0, side = 5.0, eye = 2.3, smooth_m = 12, fov = 55.0, lead_s = 3 },
}

-- weather: nil is BASE_WEATHER, the same dry weather for every build and save (until scenes version 3 it was the
-- weather a build's first run happened to load with; every result until then had this one). The type's name is unknown.
local BASE_WEATHER = 3879281504
-- A name, or a list of names tried in order, is JOAAT-hashed; the first name found in the game's live
-- weather table wins (VISE's world_helpers lists these as loaded). Wet weather is left to
-- build for CFG.weather_build_s before it is frozen: freezing at once kept the storm from showing.
local STORM = { "thunderstorm", "thunder", "hurricane", "rain" }
local WET = { rain = true, drizzle = true, hail = true, thunder = true, thunderstorm = true, hurricane = true,
              rainy = true, heavyrain = true, showers = true, downpour = true, tropicalstorm = true, squall = true }
-- Weather names tried, in order, when no weather that rains is known yet (storage "rain_weather"): each
-- is set for a few seconds and the game's rain level read; the wettest is kept for later runs.
local RAIN_PROBE = { "thunderstorm", "rain", "heavyrain", "rainy", "thunder", "hurricane", "tropicalstorm",
                     "showers", "downpour", "drizzle", "squall" }
-- Spots "busy1", "busy2", ... are the numbered busy views saved in game (spots_busy). A scene whose
-- spot is not saved is skipped.
-- Phases: real time for crowds (a slowed crowd froze in different states each run: 5 % spread against
-- 2.7 % in real time) and slow motion only for the empty street (0.6 % spread, the steadiest). Rain
-- stops in slow motion, so the storm is real time only.
-- Two sets (picked from a 2-run test, 2026-12-13):
--   short: the scenes with the most information per minute: the steadiest phase (busy2 empty_slow,
--          0.6 % between runs), a traffic and a people street in real time, the heaviest GPU scene
--          (night storm), indoor (steady, a different kind of work: interior lighting) and a highway
--          drive (streaming: where the stutters are; judge it by p99 and hitches per minute)
--   long:  every scene, the boat and indoor at night too. Measured phases are 15 s.
-- A scene with `short` is in the short set, with `short` as its phases there.
local BUSY_PHASES = { "populated", "empty_slow" }
-- busy3_player (the character close up) is left out: +3 to +13 % GPU over the same street in three runs,
-- too noisy to read, and the drive now shows the character (in the car) anyway.
local SCENES_ALL = {
    { id = "highway_interchange", title = "Highway interchange", spot = "busy2", hour = 13, phases = BUSY_PHASES,
      short = { "populated", "empty_slow" } },
    -- the report scene, in every set: the populated phase gets a screenshot halfway through measuring
    -- (the city view with the runner's fps overlay; every run ends in a PortWatch report card). The crowd
    -- is filled on arrival and gets fill_s to come in (the GPU's time still rose by about 1 % after 15 s), and it
    -- is measured measure_s, so the card's 1 % low has enough frames.
    { id = "street_crowd", title = "Busy street", spot = "busy3", hour = 13, phases = BUSY_PHASES,
      short = { "populated" }, quick = { "populated" }, shot = true, fill_s = 20, measure_s = 30 },
    { id = "street_night_storm", title = "Busy street at night in a storm", spot = "busy3", hour = 23, weather = STORM,
      phases = { "populated" }, short = { "populated" }, fill_s = 20 },
    -- fast_drive: driving (game driving AI and physics, filmed from behind; not in the city: at high speed the
    -- AI went the wrong way down a one-way street and got stuck, or crashed into buses, 2026-12-13), fast
    -- along a road on the outskirts the user saved (Ctrl+F12 standing on it, facing the way to drive;
    -- style 786492: swerves around cars, ignores lights, keeps to its side of the road)
    -- city_walk replaces city_drive: the driving AI stood still for a different part of every
    -- run (18-30 km/h on average at a set 50, once 6). Here the camera goes along the street at eye height on
    -- a fixed path, the same metres at the same second of every run (CFG.walk); the crowd and traffic are the game's.
    { id = "city_walk", title = "Walk through the city", spot = "busy3", hour = 13, phases = { "walk" },
      puddles = 0.6, fill_s = 20, measure_s = 30 },
    { id = "fast_drive", title = "Fast drive on the outskirts", spot = "fastroad",
      hour = 13, optional = true, phases = { "drive" }, short = { "drive" }, speed = 45.0,
      style = 786492, power = 1.8, traffic = false },
    { id = "water", title = "On the water", spot = "boat", hour = 13, optional = true,
      phases = { "populated" } },
    { id = "indoor_day", title = "Indoor room by day", spot = "indoor", hour = 13, optional = true,
      phases = { "populated" }, short = { "populated" } },
    { id = "indoor_night", title = "Indoor room at night", spot = "indoor", hour = 23, optional = true,
      phases = { "populated" }, settle_s = 10 }, -- its lighting still changed after 4 s (+2 % while measuring)
}

-- The scenes of one set; SCENES is the list the current run plays (and the checklist shows).
-- Sets:
--   quick      the busy street only: about 2 min a run
--   medium     the scenes with `short`, as their phases there: about 5 min
--   long       every scene: the benchmark (and the PortWatch run)
-- The long set is the reference: the smaller ones leave scenes and phases out, and play the rest the same way.
-- Old names: short = medium, report = quick.
local SETS = { quick = true, medium = true, long = true }
local SET_ALIAS = { short = "medium", report = "quick" }
local function scene_set(set: string)
    local out = {}
    for _, sc in SCENES_ALL do
        local c = nil
        if set == "quick" then
            if sc.quick then
                c = table.clone(sc)
                c.phases = sc.quick
            end
        elseif set == "medium" then
            if sc.short then
                c = table.clone(sc)
                c.phases = sc.short
            end
        elseif set == "long" then
            c = table.clone(sc)
        end
        if c then
            table.insert(out, c)
        end
    end
    return out
end
-- A plan's own scenes ("scenes" in a bench plan): "id" or "id:phase+phase", comma-separated, e.g.
-- "fast_drive,street_crowd:empty_slow". Played in SCENES_ALL's order; a scene without phases keeps its own
-- (the long set's). Unknown ids and phases are logged and left out.
local function scene_pick(spec: string): ({ any }, { string })
    local warn = {}
    local want = {}
    for item in string.gmatch(spec, "[^,]+") do
        local id, phases = string.match(item, "^([%w_]+):?([%w_+]*)$")
        if id then
            local list = {}
            for p in string.gmatch(phases, "[^+]+") do
                table.insert(list, p)
            end
            want[id] = list
        end
    end
    local out = {}
    for _, sc in SCENES_ALL do
        local list = want[sc.id]
        if list then
            want[sc.id] = nil
            local c = table.clone(sc)
            if #list > 0 then
                local ok = {}
                for _, p in list do
                    if table.find(sc.phases, p) or (sc.short and table.find(sc.short, p)) or (sc.quick and table.find(sc.quick, p)) then
                        table.insert(ok, p)
                    else
                        table.insert(warn, sc.id .. " has no phase " .. p)
                    end
                end
                c.phases = ok
            end
            if #c.phases > 0 then
                table.insert(out, c)
            end
        end
    end
    for id in want do
        table.insert(warn, "no scene " .. id)
    end
    return out, warn
end

local SCENES = scene_set("long")
local scene_set_name = "long"

local PHASE_TEXT = {
    populated = "full crowd and traffic",
    drive = "driving",
    walk = "walking",
    empty = "empty streets",
    empty_slow = "empty streets, slow motion",
}

-- Win32 virtual keys
local VK_CONTROL, VK_SHIFT, VK_F8, VK_F9, VK_F10 = 0x11, 0x10, 0x77, 0x78, 0x79

-- VISE: never pass 0 to SET_TIME_SCALE; CLEAR_AREA mask = VISE trainer's "all" mask.
local CLEAR_ALL_MASK = "0x00000007FF7FDD37"
local CAM_HASH = 0x019286A9 -- joaat32("DEFAULT_SCRIPTED_CAMERA"), as VISE's trainer uses

----------------------------------------------------------------------------------------------------

local function log(fmt, ...)
    vise.log(NAME .. ": " .. string.format(fmt, ...))
end

local function now_s(): number
    return vise.perf.now_ms() / 1000.0
end

-- Storage writes that cannot be lost: a failed set is kept and retried every tick.
local pending: { [string]: any } = {}
local pending_n = 0
local function persist(key: string, value: any)
    if vise.storage.set(key, value) then
        if pending[key] ~= nil then
            pending[key] = nil
            pending_n -= 1
        end
    elseif pending[key] == nil then
        pending[key] = value
        pending_n += 1
    else
        pending[key] = value
    end
end
local function flush_pending()
    if pending_n == 0 then
        return
    end
    for k, v in pending do
        if vise.storage.set(k, v) then
            pending[k] = nil
            pending_n -= 1
        end
    end
end

-- Call a native; on failure log once per name and return false.
local failed_once = {}
-- Verified natives VISE's name map does not resolve (or resolves unreliably): call by hash.
local BY_HASH = {
    ["MISC::_GET_PREV_WEATHER_TYPE_HASH_NAME"] = "0x4358CD16B414BD51",
    ["MISC::_GET_NEXT_WEATHER_TYPE_HASH_NAME"] = "0x09D5557CAEFDE2C9",
    ["HUD::_SET_HUD_ENABLED"] = "0xE51744387071BD00",
    ["MISC::_SET_WEATHER_TYPE_FROZEN"] = "0x247EEB5028B53208",
    ["MISC::_SET_WEATHER_TIME_SCALE"] = "0x4D39395F74FBE457",
    ["ENTITY::GET_ENTITY_FORWARD_VECTOR"] = "0xA44F6468DBED263F",
    ["CAMERA::IS_CINEMATIC_IDLE_CAM_RENDERING"] = "0x7A1B32DF74B52D9A",
    ["ENTITY::FREEZE_ENTITY_POSITION"] = "0x294E68AB82610485",
    ["ENTITY::SET_ENTITY_VISIBLE"] = "0x37B27ED0E86B4B03",
    ["ENTITY::SET_ENTITY_INVINCIBLE"] = "0x3BD903475A3C78C9",
    ["PATH::GET_CLOSEST_VEHICLE_NODE_WITH_HEADING"] = "0x34DBCCABDC3002B3",
    ["MISC::GET_GROUND_Z_AND_NORMAL_FOR_3D_COORD"] = "0x9CE61954D5D63565",
    ["PED::SET_PED_DENSITY_MULTIPLIER_THIS_FRAME"] = "0x20E10293D13ADD21",
    ["PED::SET_SCENARIO_PED_DENSITY_MULTIPLIER_THIS_FRAME"] = "0x5E3FC76785AA9EBC",
    ["VEHICLE::SET_VEHICLE_DENSITY_MULTIPLIER_THIS_FRAME"] = "0x03D84ECC9F9C8B14",
    ["VEHICLE::SET_RANDOM_VEHICLE_DENSITY_MULTIPLIER_THIS_FRAME"] = "0x6F1E15F3E06E2BBB",
    ["VEHICLE::SET_PARKED_VEHICLE_DENSITY_MULTIPLIER_THIS_FRAME"] = "0xC729E2B501205689",
    ["INTERIOR::GET_INTERIOR_FROM_ENTITY"] = "0xA89B909E4BE89767",
    ["VEHICLE::SET_AMBIENT_VEHICLE_RANGE_MULTIPLIER_THIS_FRAME"] = "0xFA3FF61B2CBDA50C",
    ["VEHICLE::SET_VEHICLE_POPULATION_BUDGET"] = "0x9A7EE6A1D6661AD0",
    ["VEHICLE::SET_RANDOM_TRAINS"] = "0x817D5675EEA93911",
    ["VEHICLE::SET_RANDOM_BOATS"] = "0xB1C924780BB2BB92",
    ["STREAMING::SET_FAR_DRAW_VEHICLES"] = "0x71172154609F503F",
    -- as VISE's trainer "Ghost Town" uses them (vise-menu natives.hpp)
    ["VEHICLE::_SET_VEHICLE_DENSITY_ON_ROADS_THIS_FRAME"] = "0x48E24B3273B0167D",
    ["VEHICLE::_SET_VEHICLE_DENSITY_MULTIPLIER_CAP"] = "0x5500241FDEFFE663",
    ["PED::_SET_WANDERING_PED_DENSITY_MULTIPLIER_THIS_FRAME"] = "0x1DF591DA54F2AAC0",
    ["VEHICLE::_DISABLE_AMBIENT_ROAD_POPULATION"] = "0x577DA37A39233D5C",
    ["VEHICLE::_ENABLE_AMBIENT_ROAD_POPULATION"] = "0x1ADD715E436F420B",
    ["VEHICLE::_CLEAR_AMBIENT_ROAD_POPULATION"] = "0xAA022C2DAAC91D0E",
    ["VEHICLE::_CLEAR_AMBIENT_VEHICLE_POPULATION"] = "0xDDC1721536129101",
    ["PED::_CLEAR_ALL_PED_POPULATION"] = "0x61911F28A157AEF7",
    ["VEHICLE::INSTANTLY_FILL_VEHICLE_POPULATION"] = "0xCFD94ED0E00FF24B",
    ["PED::INSTANTLY_FILL_PED_POPULATION"] = "0xF06B837EB8A6338C",
    ["PED::GET_PED_NEARBY_PEDS"] = "0x8173B594DC070A03",
    ["PED::GET_PED_NEARBY_VEHICLES"] = "0x05DEF27D30079634",
    ["ENTITY::DELETE_ENTITY"] = "0x42E65B68B32C7387",
    ["ENTITY::SET_ENTITY_AS_MISSION_ENTITY"] = "0xF7D1A79123E63D77",
    ["MISC::CLEAR_AREA_OF_PEDS"] = "0x13EF4B1E67AE2185",
}
-- Names to look up in VISE's native list (profiles/natives.<game version>.json in the runner
-- folder) before adding a native: hashes of the same name from other games are often different.
local function N(name: string, sig: string, ...)
    local r = table.pack(pcall(vise.native.call, BY_HASH[name] or name, sig, ...))
    if not r[1] then
        if not failed_once[name] then
            failed_once[name] = true
            log("FAIL %s: %s", name, tostring(r[2]))
        end
        return false
    end
    return true, table.unpack(r, 2, r.n)
end

-- Results of the checks, written to storage at the end. Keys are "<scene>.<item>" or "<item>".
local checks = {}
-- Where, when and in which weather each scene was played, for telling results apart that don't compare.
local setup: { [string]: any } = {}
local function check(item: string, ok: boolean, detail: string?)
    checks[item] = { ok = ok, detail = detail or "" }
    log("CHECK %s %s %s", item, ok and "ok" or "FAILED", detail or "")
end

-- Markers: kept in memory and written whole, so a dropped write loses nothing.
local recent_markers = vise.storage.get("markers") or {}
-- Continue after the highest number anywhere in storage: a dropped write can leave "marker_seq"
-- behind the list, and a reused number would hide the new marker from readers.
local marker_seq = vise.storage.get("marker_seq") or 0
for _, m in recent_markers do
    if type(m) == "table" and type(m.seq) == "number" and m.seq > marker_seq then
        marker_seq = m.seq
    end
end
local function marker(kind: string, phase: string, extra: { [string]: any }?)
    marker_seq += 1
    local m = { seq = marker_seq, kind = kind, phase = phase, t_ms = vise.perf.now_ms() }
    if extra then
        for k, v in extra do
            m[k] = v
        end
    end
    table.insert(recent_markers, m)
    while #recent_markers > 32 do
        table.remove(recent_markers, 1)
    end
    persist("markers", recent_markers)
    persist("marker_seq", marker_seq)
    persist("marker", m)
    log("MARKER %d %s %s", marker_seq, kind, phase)
end

----------------------------------------------------------------------------------------------------
-- Player and world helpers

local function player_ped()
    local okp, ped = N("PLAYER::PLAYER_PED_ID", "->h")
    if okp and vise.native.handle_valid(ped) then
        return ped
    end
    return nil
end

local function player_pos()
    local ped = player_ped()
    if not ped then
        return nil
    end
    local okc, px, py, pz = N("ENTITY::GET_ENTITY_COORDS", "h,b->v3", ped, true)
    if not okc then
        return nil
    end
    return ped, px, py, pz
end

local function weather_now(): (number?, number?)
    local _, w_prev = N("MISC::_GET_PREV_WEATHER_TYPE_HASH_NAME", "->u32")
    local _, w_next = N("MISC::_GET_NEXT_WEATHER_TYPE_HASH_NAME", "->u32")
    return w_prev, w_next
end

-- The game's live weather table: count at WEATHER_COUNT, entries from the pointer at
-- WEATHER_LIST, WEATHER_STRIDE bytes each, the type's hash in the first 4 bytes. Read once per run
-- through checked reads, so a wrong address gives nil, never a crash.
local WEATHER_COUNT, WEATHER_LIST, WEATHER_STRIDE = 0x14AB45E80, 0x14AB45EB8, 0x38
local WEATHER_KNOWN = { "sun", "sunny", "clear", "extrasunny", "clouds", "cloudy", "overcast", "drizzle", "rain",
    "hail", "thunder", "thunderstorm", "hurricane", "wind", "fog", "foggy", "misty", "smog", "snow", "neutral",
    "clearing", "blizzard", "snowlight", "xmas", "halloween" }
local weather_types: { [number]: string }? = nil -- hash -> name ("?" when no known name matches)

local function read_u64(addr: number): number?
    local b = vise.memory.read(addr, 8)
    if not b then
        return nil
    end
    return buffer.readu32(b, 4) * 4294967296 + buffer.readu32(b, 0)
end

local function survey_weather(): { [number]: string }?
    if weather_types then
        return weather_types
    end
    local cb = vise.memory.read(WEATHER_COUNT, 4)
    local count = cb and buffer.readu32(cb, 0) or 0
    local list = read_u64(WEATHER_LIST)
    if count < 1 or count > 64 or not list or list < 0x10000 then
        log("weather table not readable (count %d, list %s): names are used without checking", count, tostring(list))
        return nil
    end
    local arr = vise.memory.read(list, count * WEATHER_STRIDE)
    if not arr then
        log("weather table entries not readable")
        return nil
    end
    local by_hash = {}
    for _, n in WEATHER_KNOWN do
        by_hash[vise.joaat(n)] = n
    end
    local types = {}
    local parts = {}
    for i = 0, count - 1 do
        local h = buffer.readu32(arr, i * WEATHER_STRIDE)
        local name = by_hash[h] or "?"
        -- the game's own label for the type, when it gives one (text pointer)
        local okn, p = N("MISC::_GET_WEATHER_NAME", "u32->u64", h)
        local label = okn and p and vise.memory.read_string(p) or nil
        types[h] = name
        table.insert(parts, string.format("%s=%d%s", name, h, label and label ~= "" and ("(" .. label .. ")") or ""))
    end
    weather_types = types
    persist("weather_table", parts)
    log("weather table, %d types: %s", count, table.concat(parts, " "))
    return types
end

-- The hash to set for a scene's weather (a name or a list of names), and the name used.
local function pick_weather(w: any): (number?, string?)
    local names = type(w) == "table" and w or { w }
    local types = survey_weather()
    for _, n in names do
        local h = vise.joaat(string.lower(n))
        if not types or types[h] then
            return h, string.lower(n)
        end
    end
    log("none of %s is in the weather table; using %s", table.concat(names, ", "), names[1])
    return vise.joaat(string.lower(names[1])), string.lower(names[1])
end

local function weather_text(w: any): string
    if w == nil then
        return "normal weather"
    elseif w == STORM then
        return "heavy rain"
    end
    return string.lower(type(w) == "table" and w[1] or w)
end


-- Nearest main-road node and its heading (radians).
local function road_node(x: number, y: number, z: number)
    local outp = buffer.create(16)
    local outh = buffer.create(16)
    -- node type 0 = main roads; 1 = any road (small towns may have no main road nearby)
    local ok, found = N("PATH::GET_CLOSEST_VEHICLE_NODE_WITH_HEADING", "v3,buf,buf,i32->b", x, y, z, outp, outh, 0)
    if not (ok and found) then
        ok, found = N("PATH::GET_CLOSEST_VEHICLE_NODE_WITH_HEADING", "v3,buf,buf,i32->b", x, y, z, outp, outh, 1)
        if not (ok and found) then
            return nil
        end
    end
    return buffer.readf32(outp, 0), buffer.readf32(outp, 4), buffer.readf32(outp, 8), buffer.readf32(outh, 0)
end

----------------------------------------------------------------------------------------------------
-- Indoor spot (Ctrl+F9): the rendered view and the player's position, as they are now.

local INDOOR_KEY = "spot_indoor"
local BUSY_KEY = "spot_busy"
local BOAT_KEY = "spot_boat"
local FASTROAD_KEY = "spot_fastroad" -- start of the fast drive: the player on the road, the camera facing the way
-- Several busy views, numbered in the order saved ("busyadd:<token>" adds one).
local BUSY_LIST_KEY = "spots_busy"
-- Views saved one at a time before the list existed (2026-12-13, from vise.log; #1's FOV was not logged).
local BUSY_SEED = {
    { x = -882.48, y = -365.98, z = 28.78, cam = "view", interior = 0, label = "cars",
      view = { cam = { -880.73, -367.95, 29.63 }, rot = { -0.330, 0.0, 0.573 }, fov = 50.0 } },
    { x = -983.19, y = -363.95, z = 42.11, cam = "view", interior = 0, label = "cars",
      view = { cam = { -982.62, -366.85, 43.71 }, rot = { -0.370, 0.0, 0.058 }, fov = 50.0 } },
}
if vise.storage.get(BUSY_LIST_KEY) == nil then
    local seed = table.clone(BUSY_SEED)
    -- #2 is still the single busy spot in storage, with its real FOV
    local cur = vise.storage.get(BUSY_KEY)
    if type(cur) == "table" and cur.view and math.abs(cur.view.cam[1] - (-982.62)) < 0.05 then
        seed[2] = cur
    end
    persist(BUSY_LIST_KEY, seed)
end

local function save_view_spot(key: string, what: string, label: string?)
    local ped, px, py, pz = player_pos()
    if not ped then
        log("spot not saved: no player")
        return
    end
    local ok, cx, cy, cz = N("CAMERA::GET_FINAL_RENDERED_CAM_COORD", "->v3")
    local ok2, rx, ry, rz = N("CAMERA::GET_FINAL_RENDERED_CAM_ROT", "i32->v3", 2)
    local _, f = N("CAMERA::GET_FINAL_RENDERED_CAM_FOV", "->f32")
    if not (ok and ok2) then
        log("spot not saved: no rendered camera")
        return
    end
    local _, interior = N("INTERIOR::GET_INTERIOR_FROM_ENTITY", "h->i32", ped)
    local s = { x = px, y = py, z = pz, cam = "view", view = { cam = { cx, cy, cz }, rot = { rx, ry, rz }, fov = f or CFG.fov_fallback },
                interior = interior or 0, label = label }
    if key == BUSY_LIST_KEY then
        local list = vise.storage.get(BUSY_LIST_KEY) or {}
        table.insert(list, s)
        persist(BUSY_LIST_KEY, list)
        what = "busy #" .. #list .. (label and (" (" .. label .. ")") or "")
    else
        persist(key, s)
    end
    log("SPOT " .. what .. " saved player=(%.2f, %.2f, %.2f) cam=(%.2f, %.2f, %.2f) rot=(%.3f, %.3f, %.3f) interior=%s",
        px, py, pz, cx, cy, cz, rx, ry, rz, tostring(interior))
    if what == "indoor" and (interior or 0) == 0 then
        log("note: the game reports no interior here; the spot is kept anyway")
    end
end

local function spot_of(name: string)
    if name == "indoor" then
        return vise.storage.get(INDOOR_KEY)
    elseif name == "busy" then
        return vise.storage.get(BUSY_KEY)
    elseif name == "boat" then
        return vise.storage.get(BOAT_KEY)
    elseif name == "fastroad" then
        return vise.storage.get(FASTROAD_KEY)
    end
    local n = tonumber(name:match("^busy(%d+)$"))
    if n then
        local list = vise.storage.get(BUSY_LIST_KEY)
        return type(list) == "table" and list[n] or nil
    end
    return nil
end

----------------------------------------------------------------------------------------------------
-- Scene state: crowd mode and slow motion are re-applied every tick while active.

local crowd = "populated" -- populated | empty
local slow_active = false
local spawn_rule: number? = nil
local cam = -1
local player_held = false

-- no_traffic: a drive scene with `traffic = false` (the fast drive crashed into traffic in different
-- places every run, 2026-12-13): no moving traffic is made while it runs; parked cars and people stay.
local function fill_streets()
    N("VEHICLE::INSTANTLY_FILL_VEHICLE_POPULATION", "->")
    N("PED::INSTANTLY_FILL_PED_POPULATION", "->")
end

local no_traffic = false
local budget_off = false -- the game's own traffic is switched off for a drive (stop_drive switches it on again)
local function apply_every_tick()
    if no_traffic then
        N("VEHICLE::SET_VEHICLE_DENSITY_MULTIPLIER_THIS_FRAME", "f32->", 0.0)
        N("VEHICLE::SET_RANDOM_VEHICLE_DENSITY_MULTIPLIER_THIS_FRAME", "f32->", 0.0)
        N("VEHICLE::_SET_VEHICLE_DENSITY_ON_ROADS_THIS_FRAME", "f32->", 0.0)
    end
    if crowd == "empty" then
        N("VEHICLE::SET_VEHICLE_DENSITY_MULTIPLIER_THIS_FRAME", "f32->", 0.0)
        N("VEHICLE::SET_RANDOM_VEHICLE_DENSITY_MULTIPLIER_THIS_FRAME", "f32->", 0.0)
        N("VEHICLE::SET_PARKED_VEHICLE_DENSITY_MULTIPLIER_THIS_FRAME", "f32->", 0.0)
        N("PED::SET_PED_DENSITY_MULTIPLIER_THIS_FRAME", "f32->", 0.0)
        N("PED::SET_SCENARIO_PED_DENSITY_MULTIPLIER_THIS_FRAME", "f32->", 0.0)
        N("VEHICLE::SET_AMBIENT_VEHICLE_RANGE_MULTIPLIER_THIS_FRAME", "f32->", 0.0)
        N("VEHICLE::_SET_VEHICLE_DENSITY_ON_ROADS_THIS_FRAME", "f32->", 0.0)
        N("PED::_SET_WANDERING_PED_DENSITY_MULTIPLIER_THIS_FRAME", "f32->", 0.0)
    end
    if slow_active then
        N("MISC::SET_TIME_SCALE", "f32->", CFG.min_time_scale)
    end
end

local function set_slow(on: boolean, tag: string?)
    slow_active = on
    local ok = N("MISC::SET_TIME_SCALE", "f32->", on and CFG.min_time_scale or 1.0)
    if on and tag then
        check(tag .. ".time_scale", ok, string.format("%.2f, re-applied every frame", CFG.min_time_scale))
    end
end

-- Entities the game lists near the player (the player stands at the spot, beside the camera).
-- The native fills a managed script array: q[0] of the out buffer points at it; at +0x10 the count,
-- from +0x28 one 16-byte handle per element (layout as VISE's trainer reads it, credit Kerosene).
-- Every read goes through vise.memory.read, which returns nil instead of faulting.
local function nearby(native: string, sig: string, ...): { string }
    local ped = player_ped()
    if not ped then
        return {}
    end
    local out = buffer.create(64)
    if not N(native, sig, ped, out, ...) then
        return {}
    end
    local addr = buffer.readu32(out, 4) * 4294967296 + buffer.readu32(out, 0)
    if addr < 0x10000 then
        return {}
    end
    local hdr = vise.memory.read(addr, 0x28)
    if not hdr then
        return {}
    end
    local count = buffer.readu32(hdr, 16)
    if count == 0 or count > 256 or buffer.readu32(hdr, 20) ~= 0 then
        return {}
    end
    local arr = vise.memory.read(addr + 0x28, count * 16)
    if not arr then
        return {}
    end
    local list = {}
    for i = 0, count - 1 do
        local h = buffer.readstring(arr, i * 16, 16)
        if vise.native.handle_valid(h) then
            table.insert(list, h)
        end
    end
    return list
end

local function delete_entity(h: string): boolean
    N("ENTITY::SET_ENTITY_AS_MISSION_ENTITY", "h,b,b->", h, true, true)
    local hb = buffer.create(16)
    buffer.writestring(hb, 0, h)
    return (N("ENTITY::DELETE_ENTITY", "buf->", hb))
end

local function delete_nearby(): (number, number)
    local nv, np = 0, 0
    for _, v in nearby("PED::GET_PED_NEARBY_VEHICLES", "h,buf->") do
        if delete_entity(v) then nv += 1 end
    end
    for _, p in nearby("PED::GET_PED_NEARBY_PEDS", "h,buf,i32->", -1) do
        if delete_entity(p) then np += 1 end
    end
    return nv, np
end

local function clear_all(at)
    N("VEHICLE::_CLEAR_AMBIENT_VEHICLE_POPULATION", "->")
    N("VEHICLE::_CLEAR_AMBIENT_ROAD_POPULATION", "->")
    N("PED::_CLEAR_ALL_PED_POPULATION", "b,b,b->", true, true, true)
    N("MISC::CLEAR_AREA_OF_PEDS", "v3,f32,b,b,b->", at[1], at[2], at[3], CFG.clear_radius, false, false, false)
    local nv, np = delete_nearby()
    if nv + np > 0 then
        log("empty: deleted %d vehicle(s) and %d ped(s) near the spot", nv, np)
    end
    return N("MISC::CLEAR_AREA", "v3,f32,u64->", at[1], at[2], at[3], CFG.clear_radius, CLEAR_ALL_MASK)
end

----------------------------------------------------------------------------------------------------
-- Wet weather held for the whole scene: the rain level is forced every 2 s (frozen weather alone gave a
-- storm with thunder far away and no rain in view, 2026-12-13), and the weather type is set again if
-- the game moved off it.
local weather_hold = { on = false, hash = 0, got = 0, t = 0.0, resets = 0, samples = 0, probing = false }
local function weather_tick()
    if not weather_hold.on then
        return
    end
    if weather_hold.probing then
        return -- the probe reads each weather's own rain
    end
    N("MISC::SET_RAIN", "f32->", 1.0) -- every tick: an override the weather may undo between frames
    if now_s() - weather_hold.t < 2.0 then
        return
    end
    weather_hold.t = now_s()
    if weather_hold.samples < 10 then
        -- the rain level over the scene's first 20 s (the rain showed for a moment only, 2026-12-13)
        weather_hold.samples += 1
        local okr, lvl = N("MISC::GET_RAIN_LEVEL", "->f32")
        local okq, pud = N("MISC::_GET_RAIN_PUDDLE_LEVEL", "->f32")
        log("weather: rain level %s, puddles %s", okr and lvl and string.format("%.2f", lvl) or "?",
            okq and pud and string.format("%.2f", pud) or "?")
    end
    N("MISC::SET_WIND_SPEED", "f32->", 10.0)
    local _, w = weather_now()
    if w and w ~= weather_hold.got then
        weather_hold.resets += 1
        N("MISC::SET_CURR_WEATHER_STATE", "u32,u32,f32,b->", weather_hold.hash, weather_hold.hash, 0.0, true)
        local _, w2 = weather_now()
        weather_hold.got = w2 or weather_hold.got
    end
end
local function weather_release()
    if weather_hold.on then
        if weather_hold.resets > 0 then
            log("weather: set again %d time(s) during the scene", weather_hold.resets)
        end
        N("MISC::SET_RAIN", "f32->", -1.0)
        N("MISC::SET_WIND_SPEED", "f32->", -1.0)
    end
    weather_hold.on, weather_hold.resets, weather_hold.samples = false, 0, 0
end

local function model_list(names: { string }): { string }
    local out = {}
    for _, n in names do
        local h = vise.mm3_64(string.lower(n))
        local ok, valid = N("STREAMING::IS_MODEL_VALID", "u64->b", h)
        if ok and valid then
            table.insert(out, h)
            N("STREAMING::REQUEST_MODEL", "u64->", h)
        end
    end
    return out
end

local function closest_vehicle(pt): string?
    local ok, h = N("VEHICLE::GET_CLOSEST_VEHICLE", "v3,f32,u64,i32->h", pt[1], pt[2], pt[3], 3.0, "0x0", 70)
    if ok and h and vise.native.handle_valid(h) then
        return h
    end
    return nil
end

-- Script-placed entities: DELETE_ENTITY reported success but placed cars stayed (2026-12-13). After
-- the delete, anything that still exists is moved far below the map, hidden, frozen and without
-- collision, each at its own point `slot` x 60 m apart. All at one point (as before 2026-12-14), 24
-- cars sat inside each other and the game ran at 1-3 fps from then on (an endurance run).
local function remove_extra(h: string, slot: number?): (boolean, boolean)
    if not vise.native.handle_valid(h) then
        return false, false
    end
    delete_entity(h)
    local ok, exists = N("ENTITY::DOES_ENTITY_EXIST", "h->b", h)
    if ok and exists == false then
        return true, false
    end
    -- cars: the vehicle delete as well (DELETE_ENTITY removed the drivers but left every car, 2026-12-13)
    local hb = buffer.create(16)
    buffer.writestring(hb, 0, h)
    N("VEHICLE::DELETE_VEHICLE", "buf->", hb)
    ok, exists = N("ENTITY::DOES_ENTITY_EXIST", "h->b", h)
    if ok and exists == false then
        return true, false
    end
    N("ENTITY::SET_ENTITY_COLLISION", "h,b,b->", h, false, false)
    N("ENTITY::SET_ENTITY_COORDS", "h,v3,b,b,b,b,f32->", h, 60.0 * (slot or 0), 0.0, -500.0, false, false, false, false, 0.0)
    N("ENTITY::FREEZE_ENTITY_POSITION", "h,b->", h, true)
    N("ENTITY::SET_ENTITY_VISIBLE", "h,b->", h, false)
    -- and let the game clean it up when it wants to
    local hb2 = buffer.create(16)
    buffer.writestring(hb2, 0, h)
    N("ENTITY::SET_ENTITY_AS_NO_LONGER_NEEDED", "buf->", hb2)
    return false, true
end

-- VISE's block on everything that spawns (what a script places as well).
local function block_spawns(on: boolean, tag: string)
    if on and spawn_rule == nil and vise.spawn and vise.spawn.available() then
        local tok, err = vise.spawn.add_rule({ kind = "any", action = "block" })
        if type(tok) == "number" then
            spawn_rule = tok
        end
        check(tag .. ".spawn_block", type(tok) == "number", err)
    elseif not on and spawn_rule then
        vise.spawn.remove(spawn_rule)
        spawn_rule = nil
    end
end

local function set_crowd(mode: string, at, tag: string)
    if mode == "empty" then
        block_spawns(true, tag)
        -- ambient traffic does not pass VISE's spawn hooks: switch the population off as well
        N("VEHICLE::SET_VEHICLE_POPULATION_BUDGET", "i32->", 0)
        N("VEHICLE::SET_RANDOM_TRAINS", "b->", false)
        N("VEHICLE::SET_RANDOM_BOATS", "b->", false)
        N("STREAMING::SET_FAR_DRAW_VEHICLES", "b->", false)
        N("VEHICLE::_SET_VEHICLE_DENSITY_MULTIPLIER_CAP", "f32->", 0.0)
        N("VEHICLE::_DISABLE_AMBIENT_ROAD_POPULATION", "b,b->", true, true)
        local okc = clear_all(at)
        check(tag .. ".clear_area", okc, string.format("%.0f m", CFG.clear_radius))
    else
        if spawn_rule then
            vise.spawn.remove(spawn_rule)
            spawn_rule = nil
        end
        if crowd == "empty" then
            N("VEHICLE::SET_VEHICLE_POPULATION_BUDGET", "i32->", 3)
            N("VEHICLE::SET_RANDOM_TRAINS", "b->", true)
            N("VEHICLE::SET_RANDOM_BOATS", "b->", true)
            N("STREAMING::SET_FAR_DRAW_VEHICLES", "b->", true)
            N("VEHICLE::_SET_VEHICLE_DENSITY_MULTIPLIER_CAP", "f32->", 1.0)
            N("VEHICLE::_ENABLE_AMBIENT_ROAD_POPULATION", "->")
            -- refill at once, so the next phase starts from a comparable crowd
            fill_streets()
        end
    end
    crowd = mode
end

local function release_player()
    if player_held then
        local ped = player_ped()
        if ped then
            N("ENTITY::FREEZE_ENTITY_POSITION", "h,b->", ped, false)
            N("ENTITY::SET_ENTITY_VISIBLE", "h,b->", ped, true)
            N("ENTITY::SET_ENTITY_INVINCIBLE", "h,b->", ped, false)
            local okpid, pid = N("PLAYER::PLAYER_ID", "->i32")
            if okpid and pid then
                N("PLAYER::SET_PLAYER_INVINCIBLE", "i32,b->", pid, false)
            end
        end
        player_held = false
    end
end

-- Driving: a route along the road from a start point, the player's car, and steering every tick.

local drive = { on = false, t0 = 0.0, pts = {} :: { { number } }, cum = {} :: { number }, veh = nil :: string?,
                stuck = 0, speed = 20.0, style = 0, power = 1.0, prev_sp = 0.0, hard_stops = 0, clear_t = 0.0, cleared = 0, tag = nil :: string?, last = { 0.0, 0.0 }, sample_t = 0.0, top = 0.0,
                dest = nil :: { number }?, next_dest = nil :: { number }?, moved = 0.0,
                slow_total = 0.0 }
-- The drive's car can't always be deleted; each one moved away gets a slot of its own for the whole run: cars
-- inside each other stopped the game once (remove_extra).
local away_slot = 0

-- The walk while it plays (CFG.walk): a point per metre, and where the character is on it.
local walk = { on = false, t0 = 0.0, pts = {} :: { { number } }, rad = true, cfg = CFG.walk :: any, up = 0.0, stop_s = math.huge }

-- A route of road nodes: from the node nearest the start, keep probing `step_m` ahead in the direction of
-- travel and take the nearest node there (main roads first), aligning each node's heading with the travel.
local function road_route(x: number, y: number, z: number, length: number, dir: { number }?): boolean
    local nx, ny, nz, h = road_node(x, y, z)
    if not nx then
        return false
    end
    local fx, fy = -math.sin(h), math.cos(h)
    -- a node's heading may point either way along the road: follow the given direction of travel
    if dir and fx * dir[1] + fy * dir[2] < 0 then
        fx, fy = -fx, -fy
    end
    drive.pts, drive.cum = { { nx, ny, nz } }, { 0 }
    local total, guard = 0.0, 0
    local step = CFG.drive.step_m
    while total < length and guard < 400 do
        guard += 1
        local last = drive.pts[#drive.pts]
        -- straight on first; where the road ahead ends (a junction, a bend), try turning
        local qx, qy, qz, qh, dx, dy, d
        for _, turn in { 0, 35, -35, 70, -70, 100, -100 } do
            local a = math.rad(turn)
            local tx, ty = fx * math.cos(a) - fy * math.sin(a), fx * math.sin(a) + fy * math.cos(a)
            qx, qy, qz, qh = road_node(last[1] + tx * step, last[2] + ty * step, last[3])
            if qx then
                dx, dy = qx - last[1], qy - last[2]
                d = math.sqrt(dx * dx + dy * dy)
                if d >= 3.0 and (dx * tx + dy * ty) > 0 then
                    fx, fy = tx, ty
                    break
                end
            end
            qx = nil
        end
        if not qx then
            step += CFG.drive.step_m
            if step > 120 then
                break
            end
            continue
        end
        local hx, hy = -math.sin(qh), math.cos(qh)
        if hx * fx + hy * fy < 0 then
            hx, hy = -hx, -hy
        end
        if d >= 3.0 and (dx * fx + dy * fy) > 0 then
            total += d
            table.insert(drive.pts, { qx, qy, qz })
            table.insert(drive.cum, total)
            fx, fy = hx, hy
        else
            -- same node again or behind us: probe further along the current direction
            step += CFG.drive.step_m
            if step > 120 then
                break
            end
            continue
        end
        step = CFG.drive.step_m
    end
    log("drive: route of %d nodes, %.0f m from (%.1f, %.1f)", #drive.pts, total, nx, ny)
    return total >= length * 0.5
end

-- The drive task towards the current destination (the end of the route).
local function drive_task(ped: string, v: string): boolean
    local D, dd = CFG.drive, drive.dest
    local ok = N("TASK::TASK_VEHICLE_DRIVE_TO_COORD", "h,h,v3,f32,i32,u64,i32,f32,f32->",
        ped, v, dd[1], dd[2], dd[3], drive.speed, 0, "0x0", drive.style or D.style, 10.0, -1.0)
    N("TASK::SET_DRIVE_TASK_CRUISE_SPEED", "h,f32->", ped, drive.speed)
    N("TASK::SET_DRIVE_TASK_MAX_CRUISE_SPEED", "h,f32->", ped, drive.speed)
    N("PED::SET_DRIVER_ABILITY", "h,f32->", ped, 1.0)
    N("PED::SET_DRIVER_AGGRESSIVENESS", "h,f32->", ped, 1.0)
    return ok
end

-- The traffic near the player removed, except the player's own car.
local function clear_traffic(): number
    N("VEHICLE::_CLEAR_AMBIENT_ROAD_POPULATION", "->")
    local n = 0
    for _, v in nearby("PED::GET_PED_NEARBY_VEHICLES", "h,buf->") do
        if v ~= drive.veh and delete_entity(v) then
            n += 1
        end
    end
    return n
end

-- A new route from (x, y, z) towards `dir`, and its farthest point as the destination; false when the road
-- doesn't lead far enough.
local function drive_on_from(x: number, y: number, z: number, dir: { number }?): boolean
    road_route(x, y, z, CFG.drive.route_m, dir)
    local b = drive.pts[#drive.pts]
    for _, q in drive.pts do
        if (q[1] - x) ^ 2 + (q[2] - y) ^ 2 > (b[1] - x) ^ 2 + (b[2] - y) ^ 2 then
            b = q
        end
    end
    local ped = player_ped()
    if b and ped and drive.veh and (b[1] - x) ^ 2 + (b[2] - y) ^ 2 > CFG.drive.reroute_m ^ 2 then
        drive.dest = { b[1], b[2], b[3] }
        return drive_task(ped, drive.veh)
    end
    return false
end

local function drive_tick()
    if no_traffic and now_s() - drive.clear_t >= 1.0 then
        drive.clear_t = now_s()
        drive.cleared += clear_traffic()
    end
    if not drive.on or not drive.veh or now_s() - drive.sample_t < 0.5 then
        return
    end
    local t = now_s()
    local okp, x, y, z = N("ENTITY::GET_ENTITY_COORDS", "h,b->v3", drive.veh, true)
    if not okp or not x then
        return
    end
    local step = math.sqrt((x - drive.last[1]) ^ 2 + (y - drive.last[2]) ^ 2)
    local sp = step / math.max(0.05, t - drive.sample_t)
    drive.top = math.max(drive.top, sp)
    -- a hard stop (more than half the speed gone in half a second from above 36 km/h): a crash, or
    -- braking hard for something in the way; counted to tell runs apart
    if drive.prev_sp > 10.0 and sp < drive.prev_sp * 0.5 then
        drive.hard_stops += 1
    end
    drive.prev_sp = sp
    drive.moved += step
    if sp < CFG.drive.slow_ms then
        drive.slow_total += t - drive.sample_t
    end
    drive.last, drive.sample_t = { x, y }, t
    local dd = drive.dest
    if dd and (x - dd[1]) ^ 2 + (y - dd[2]) ^ 2 < CFG.drive.reroute_m ^ 2 then
        local ped = player_ped()
        if drive.next_dest and ped then
            drive.dest, drive.next_dest = drive.next_dest, nil
            drive_task(ped, drive.veh)
            return
        end
        local okf, ex, ey = N("ENTITY::GET_ENTITY_FORWARD_VECTOR", "h->v3", drive.veh)
        if drive_on_from(x, y, z, okf and ex and { ex, ey } or nil) then
            drive.stuck += 1 -- here: routes added on the way
        end
    end
end

-- How far along the path the camera is after `s` seconds (m).
local function walk_dist(s: number): number
    return walk.cfg.speed * math.min(s, walk.stop_s)
end

-- The walk's path from the road's nodes (road_route): moved to the side, a point every `grid` metres, smoothed.
local function plan_walk(): number
    local W = walk.cfg
    local raw = {}
    local carry = 0.0
    for i = 1, #drive.pts - 1 do
        local p, q = drive.pts[i], drive.pts[i + 1]
        local dx, dy = q[1] - p[1], q[2] - p[2]
        local l = math.sqrt(dx * dx + dy * dy)
        local m = carry
        while m < l do
            local k = m / l
            table.insert(raw, { p[1] + dx * k + dy / l * W.side, p[2] + dy * k - dx / l * W.side, p[3] + (q[3] - p[3]) * k })
            m += W.grid
        end
        carry = m - l
    end
    drive.pts, drive.cum = {}, {}
    local X, Y, Z = { 0.0 }, { 0.0 }, { 0.0 } -- X[i + 1]: the sum of the first i points
    for i, p in raw do
        X[i + 1], Y[i + 1], Z[i + 1] = X[i] + p[1], Y[i] + p[2], Z[i] + p[3]
    end
    walk.pts = {}
    for i = 1, #raw do
        local w = math.floor(W.smooth_m / W.grid)
        local a, b = math.max(1, i - w), math.min(#raw, i + w)
        local n = b - a + 1
        walk.pts[i] = { (X[b + 1] - X[a]) / n, (Y[b + 1] - Y[a]) / n, (Z[b + 1] - Z[a]) / n }
    end
    return #walk.pts
end

-- The point `d` metres along the path.
local function walk_at(d: number): (number, number, number)
    local at = math.clamp(d / walk.cfg.grid, 0, #walk.pts - 1.001) + 1
    local i = math.floor(at)
    local p, q, k = walk.pts[i], walk.pts[i + 1], at - i
    return p[1] + (q[1] - p[1]) * k, p[2] + (q[2] - p[2]) * k, p[3] + (q[3] - p[3]) * k
end

-- The character (and the camera on them) to where the walk is after `s` seconds.
local function walk_to(s: number)
    local ped = player_ped()
    if not ped or #walk.pts < 2 then
        return
    end
    local d = walk_dist(s)
    local x, y, z = walk_at(d)
    N("ENTITY::SET_ENTITY_COORDS", "h,v3,b,b,b,b,f32->", ped, x, y, z, false, false, false, false, 0.0)
    -- looking at the path 10 m on, so it turns gently
    local ax, ay = walk_at(d + 10)
    if (ax - x) ^ 2 + (ay - y) ^ 2 > 1.0 then
        local h = math.atan2(-(ax - x), ay - y)
        N("ENTITY::SET_ENTITY_HEADING", "h,f32->", ped, walk.rad and h or math.deg(h) % 360)
    end
end

local function walk_tick()
    if not walk.on then
        return
    end
    walk_to(now_s() - walk.t0)
end

local function stop_walk()
    if walk.on then
        walk.on = false
        local ped = player_ped()
        if ped then
            N("ENTITY::SET_ENTITY_COLLISION", "h,b,b->", ped, true, true)
        end
    end
end

local function stop_drive()
    stop_walk()
    if drive.veh then
        local ped = player_ped()
        if ped then
            N("TASK::CLEAR_PED_TASKS_IMMEDIATELY", "h->", ped)
        end
        if (drive.power or 1.0) > 1.0 then
            N("VEHICLE::SET_VEHICLE_CHEAT_POWER_INCREASE", "h,f32->", drive.veh, 1.0)
        end
        -- the player out of the car first: the removal moves the car under the map (with the player in
        -- it, the next scene's camera failed and the character died, 2026-12-13)
        local ped = player_ped()
        if ped then
            N("TASK::TASK_LEAVE_VEHICLE", "h,h,i32->", ped, drive.veh, 16) -- 16: out at once
            local oki, inside = N("PED::IS_PED_IN_ANY_VEHICLE", "h,b->b", ped, false)
            if oki and inside then
                local okp, x, y, z = N("ENTITY::GET_ENTITY_COORDS", "h,b->v3", drive.veh, true)
                if okp and x then
                    N("ENTITY::SET_ENTITY_COORDS", "h,v3,b,b,b,b,f32->", ped, x + 3.0, y, z + 1.0, false, false, false, false, 0.0)
                end
                oki, inside = N("PED::IS_PED_IN_ANY_VEHICLE", "h,b->b", ped, false)
            end
            if oki and inside then
                log("drive: the player is still in the car after leaving it")
            end
        end
        if drive.on and drive.tag then
            local secs = now_s() - drive.t0
            local avg = drive.moved / math.max(1.0, secs)
            -- fails only when the car was mostly stuck: traffic makes the pace differ between runs
            check(drive.tag .. ".speed", avg >= drive.speed * 0.3, string.format(
                "%.0f m in %.0f s: average %.0f km/h, top %.0f km/h (set %.0f km/h); %d hard stop(s); %d route(s) added on the way%s",
                drive.moved, secs, avg * 3.6, drive.top * 3.6, drive.speed * 3.6, drive.hard_stops, drive.stuck,
                no_traffic and string.format("; no traffic, %d car(s) removed", drive.cleared) or "")
                .. string.format("; %.0f s below %.0f km/h", drive.slow_total, CFG.drive.slow_ms * 3.6))
        end
        away_slot += 1
        remove_extra(drive.veh, away_slot)
    end
    drive.on, drive.veh, drive.stuck, drive.next_dest = false, nil, 0, nil
    no_traffic = false
    if budget_off then
        budget_off = false
        N("VEHICLE::SET_VEHICLE_POPULATION_BUDGET", "i32->", 3)
        N("VEHICLE::_SET_VEHICLE_DENSITY_MULTIPLIER_CAP", "f32->", 1.0)
    end
end

local function drop_camera()
    if cam >= 0 then
        N("CAMERA::RENDER_SCRIPT_CAMS", "b,b,i32,b,b,i32->", false, false, 0, true, false, 0)
        N("CAMERA::DESTROY_CAM", "i32,b->", cam, false)
        cam = -1
    end
end

local function restore()
    stop_drive()
    weather_release()
    N("MISC::_CLEAR_PUDDLE_LEVEL_OVERRIDE", "->")
    set_slow(false)
    set_crowd("populated", nil, "restore")
    drop_camera()
    release_player()
    N("MISC::_SET_WEATHER_TYPE_FROZEN", "b->", false)
    N("MISC::_SET_WEATHER_TIME_SCALE", "f32->", 1.0)
    N("CLOCK::PAUSE_CLOCK", "b->", false)
    N("HUD::_SET_HUD_ENABLED", "b->", true)
end

----------------------------------------------------------------------------------------------------
-- The run as a list of steps. A step is { f, text, est, scene, phase }: f is called every tick until it
-- returns true; text and est (expected seconds) feed the on-screen checklist and the time left.

type Step = { f: (number) -> boolean, text: string, est: number, scene: number, phase: string? }

local run: { Step } | nil = nil
local step_i, step_t0 = 0, 0.0
local idle_cam_phases = {}

-- What the checklist shows; written by the tick, read by the HUD callback (same interpreter).
local view = {
    active = false,         -- a run is going
    finished_at = -1.0,     -- now_s() when the last run ended (the panel stays a few seconds)
    finished_text = "",
    scene_state = {},       -- [scene index] = "now" | "done" | "skipped"
    phase_state = {},       -- [phase name] = "now" | "done"
    panel_w = 0.0,          -- the checklist's widest width this run: it never shrinks, so it never jitters
    hide_until = -1.0,      -- now_s() until which the checklist is hidden (for a screenshot)
}

-- Frame times (ms) with their time, recorded every frame by the checklist's draw callback.
local frame_ring: { { number } } = {}
local function note_frame(t: number, ms: number)
    table.insert(frame_ring, { t, ms })
    while #frame_ring > 0 and t - frame_ring[1][1] > 10 do
        table.remove(frame_ring, 1)
    end
end

-- Steady over the last `window` seconds? Also returns the median and the slowest frame.
local function frames_steady(window: number): (boolean, number, number)
    local now = now_s()
    -- the frames must reach back over most of the window; how many there are depends on the build's speed
    if #frame_ring == 0 or now - frame_ring[1][1] < window * 0.75 then
        return false, 0, 0
    end
    local v = {}
    for _, f in frame_ring do
        if now - f[1] <= window then
            table.insert(v, f[2])
        end
    end
    if #v < 5 then -- under about 1 fps nothing can be told
        return false, 0, 0
    end
    table.sort(v)
    local med, worst = v[(#v + 1) // 2], v[#v]
    return worst <= CFG.steady.ratio * med, med, worst
end

-- A step that waits for steady frames, at most max_s; with no frame times (no checklist) it passes.
local function wait_steady(tag: string, max_s: number)
    return function(_)
        local waited = now_s() - step_t0
        if #frame_ring == 0 and waited > 2 then
            return true -- no checklist callback, so no frame times: nothing to wait for
        end
        local ok, med, worst = frames_steady(CFG.steady.window_s)
        -- the window reaches back into the settle time before this step, so a steady scene passes at once
        if ok or waited >= max_s then
            check(tag .. ".steady", ok, string.format("%s after %.1f s: median %.1f ms, slowest %.1f ms",
                ok and "steady" or "NOT steady, went on", waited, med, worst))
            return true
        end
        return false
    end
end

local function wait_s(s: number)
    return function(_) return now_s() - step_t0 >= s end
end

local function once(fn: () -> ())
    return function(_) fn(); return true end
end

-- shot: halfway through, hide the checklist for CFG.shot.hide_s and send a "shot" marker after
-- CFG.shot.lead_s (a few frames drawn without it); the capture side takes the screenshot on the marker.
local function measure(phase: string, si: number, seconds: number?, shot: boolean?)
    local length = seconds or CFG.measure_s
    local started = false
    local idle_seen = false
    local shot_state = shot and "todo" or "none"
    local shot_t = length * 0.5
    return function(_)
        if not started then
            started = true
            step_t0 = now_s()
            view.phase_state[phase] = "now"
            marker("start", phase, { seconds = length, scene = si, scenes = #SCENES })
            return false
        end
        local e = now_s() - step_t0
        if shot_state == "todo" and e >= shot_t then
            shot_state = "hidden"
            view.hide_until = now_s() + CFG.shot.hide_s
        elseif shot_state == "hidden" and e >= shot_t + CFG.shot.lead_s then
            shot_state = "sent"
            marker("shot", phase, { scene = si })
        end
        local ok, idle = N("CAMERA::IS_CINEMATIC_IDLE_CAM_RENDERING", "->b")
        if ok and idle and not idle_seen then
            idle_seen = true
            table.insert(idle_cam_phases, phase)
            log("idle camera seen during %s", phase)
        end
        if e >= length then
            marker("end", phase)
            view.phase_state[phase] = "done"
            return true
        end
        return false
    end
end

-- Steps of a drive phase: route, car, player in, rolling start; then the caller measures.
local function drive_steps(add, guarded, st, tag: string, name: string, sc)
    local D = CFG.drive
    local model = nil
    add(guarded(once(function()
        stop_drive()
        drive.speed, drive.style, drive.power = sc.speed or D.speed, sc.style or D.style, sc.power or D.power
        no_traffic, drive.cleared, drive.clear_t = sc.traffic == false, 0, now_s()
        if no_traffic then
            drive.cleared += clear_traffic()
        end
        -- the saved spot is the player standing on the road, the camera facing the way to drive
        local start = st.at
        local dir = nil
        if st.cam and st.cam.rot then
            dir = { -math.sin(st.cam.rot[3]), math.cos(st.cam.rot[3]) }
        end
        -- a road-node route from the start (the same each run); its end is the destination, which the
        -- driving AI finds its own way to. Near it, drive_tick adds the next route.
        road_route(start[1], start[2], start[3], D.plan_m, dir)
        if #drive.pts < 2 then
            check(tag .. ".route", false, "no road at the start")
            drive.pts = {}
            return
        end
        -- the destination: the route point farthest from the start in a straight line (a route that
        -- winds back towards the start would let the driving AI take a short way there)
        local function farthest(from: number, upto: number): number
            local p, best, best_d = drive.pts[from], from, -1.0
            for i = from, #drive.pts do
                local d = (drive.pts[i][1] - p[1]) ^ 2 + (drive.pts[i][2] - p[2]) ^ 2
                if drive.cum[i] <= upto and d > best_d then
                    best, best_d = i, d
                end
            end
            return best
        end
        local bi = farthest(1, D.route_m)
        local ni = farthest(bi, math.huge)
        local a, b, c = drive.pts[1], drive.pts[bi], drive.pts[ni]
        drive.dest = { b[1], b[2], b[3] }
        -- the second leg, when it leads clearly farther on; otherwise drive_tick looks for one
        drive.next_dest = (c[1] - b[1]) ^ 2 + (c[2] - b[2]) ^ 2 > (2 * D.reroute_m) ^ 2 and { c[1], c[2], c[3] } or nil
        local apart = math.sqrt((b[1] - a[1]) ^ 2 + (b[2] - a[2]) ^ 2)
        check(tag .. ".route", apart >= D.min_route_m, string.format("start (%.0f, %.0f), destination (%.0f, %.0f), %.0f m apart, %.0f m along the road; %s",
            a[1], a[2], b[1], b[2], apart, drive.cum[bi], drive.next_dest and
            string.format("then on to (%.0f, %.0f), %.0f m along", c[1], c[2], drive.cum[ni]) or "no second leg planned"))
        local models = model_list(CFG.veh_models)
        model = models[1]
        if model then
            local a, b = drive.pts[1], drive.pts[2]
            N("VISE::_CREATE_VEHICLE", "u64,v3,f32->i32", model, a[1], a[2], a[3] + 0.5, math.atan2(-(b[1] - a[1]), b[2] - a[2]))
        end
    end)), "building the route and the car", 0, name)
    add(guarded(function(_)
        if #drive.pts < 2 or not model then
            return true
        end
        local v = closest_vehicle({ drive.pts[1][1], drive.pts[1][2], drive.pts[1][3] })
        if v then
            -- a car that stood there already drives differently: give the placed one a few seconds to appear
            local okm, m = N("ENTITY::GET_ENTITY_MODEL", "h->u64", v)
            if okm and m and tostring(m) ~= tostring(model) then
                if now_s() - step_t0 < 4 then
                    return false
                end
                log("drive: the nearest car's model is %s, placed was %s", tostring(m), tostring(model))
            end
            drive.veh = v
            if no_traffic then
                -- make no traffic at all, rather than delete some ten cars a second while measuring
                budget_off = true
                N("VEHICLE::SET_VEHICLE_POPULATION_BUDGET", "i32->", 0)
                N("VEHICLE::_SET_VEHICLE_DENSITY_MULTIPLIER_CAP", "f32->", 0.0)
            end
            local ped = player_ped()
            if ped then
                N("ENTITY::FREEZE_ENTITY_POSITION", "h,b->", ped, false)
                N("ENTITY::SET_ENTITY_VISIBLE", "h,b->", ped, true)
                N("PED::SET_PED_INTO_VEHICLE", "h,h,i32->", ped, v, -1)
            end
            N("ENTITY::SET_ENTITY_INVINCIBLE", "h,b->", v, true)
            -- more engine power and top speed: the car's own physics, the driving AI still steers
            if (drive.power or 1.0) > 1.0 then
                N("VEHICLE::SET_VEHICLE_CHEAT_POWER_INCREASE", "h,f32->", v, drive.power)
                N("VEHICLE::MODIFY_VEHICLE_TOP_SPEED", "h,f32->", v, 40.0)
            end
            -- chase camera: a script camera fixed behind and above the car, looking a little ahead of it
            -- (the game's default camera here was the driver's view, mostly dashboard)
            if cam >= 0 then
                N("CAMERA::ATTACH_CAM_TO_ENTITY", "i32,h,v3,b->", cam, v, 0.0, -D.cam_back, D.cam_up, true)
                N("CAMERA::POINT_CAM_AT_ENTITY", "i32,h,v3,b->", cam, v, 0.0, D.cam_look, 0.6, true)
                N("CAMERA::SET_CAM_FOV", "i32,f32->", cam, D.cam_fov)
            end
            drive.on, drive.t0, drive.stuck, drive.tag = true, now_s(), 0, tag
            drive.moved, drive.top, drive.sample_t, drive.prev_sp, drive.hard_stops = 0.0, 0.0, now_s(), 0.0, 0
            drive.last = { drive.pts[1][1], drive.pts[1][2] }
            drive.slow_total = 0.0
            local okt = ped and drive_task(ped, v)
            if not okt then
                check(tag .. ".drive_task", false, "TASK_VEHICLE_DRIVE_TO_COORD failed")
            end
            N("VEHICLE::SET_VEHICLE_FORWARD_SPEED", "h,f32->", v, drive.speed * 0.5)
            local okin, inside = N("PED::IS_PED_IN_ANY_VEHICLE", "h,b->b", ped or "", false)
            check(tag .. ".drive", okin and inside == true, okin and (inside and "player in the car" or
                "player NOT in the car: the camera will not follow") or "could not check")
            return true
        end
        return now_s() - step_t0 >= 8
    end), "getting into the car", 1, name)
    add(guarded(function(_)
        if not drive.on then
            check(tag .. ".drive", false, "no car to drive")
            return true
        end
        if now_s() - step_t0 >= D.lead_s then
            local a = drive.pts[1]
            local okp, x, y = N("ENTITY::GET_ENTITY_COORDS", "h,b->v3", drive.veh, true)
            local moved = okp and x and math.sqrt((x - a[1]) ^ 2 + (y - a[2]) ^ 2) or 0
            check(tag .. ".moving", moved > 20, string.format("%.0f m from the start after the rolling start", moved))
            return true
        end
        return false
    end), "rolling start", D.lead_s, name)
end

-- Steps of a walk phase: the path, the camera on the (hidden) character, and off.
local function walk_steps(add, guarded, skip: () -> (), st, tag: string, name: string, W: any, length: number)
    local from = nil :: { number }?
    add(guarded(once(function()
        local dir = st.cam and st.cam.rot and { -math.sin(st.cam.rot[3]), math.cos(st.cam.rot[3]) } or nil
        walk.cfg, walk.stop_s = W, W.lead_s + length
        road_route(st.at[1], st.at[2], st.at[3], W.route_m, dir)
    end)), "getting ready to walk", 0, name)
    add(guarded(once(function()
        local need = walk_dist(walk.stop_s)
        local n = plan_walk()
        check(tag .. ".route", (n - 1) * W.grid >= need, string.format("%.0f m of way, %.0f m needed", (n - 1) * W.grid, need))
        local ped = player_ped()
        if not ped or (n - 1) * W.grid < need then
            log("%s: skipped, the way is too short", tag) -- the camera would stand still at its end
            skip()
            return
        end
        N("ENTITY::FREEZE_ENTITY_POSITION", "h,b->", ped, true)
        N("ENTITY::SET_ENTITY_VISIBLE", "h,b->", ped, false)
        N("ENTITY::SET_ENTITY_COLLISION", "h,b,b->", ped, false, false)
        walk.rad = true
        walk_to(0)
        -- the heading's unit, checked against the way the character then faces
        local a, b = walk.pts[1], walk.pts[math.min(n, 1 + math.ceil(10 / W.grid))]
        local l = math.max(1e-6, math.sqrt((b[1] - a[1]) ^ 2 + (b[2] - a[2]) ^ 2))
        local okf, ex, ey = N("ENTITY::GET_ENTITY_FORWARD_VECTOR", "h->v3", ped)
        if okf and ex and (ex * (b[1] - a[1]) + ey * (b[2] - a[2])) / l < 0.9 then
            walk.rad = false
            walk_to(0)
        end
        -- the character's origin is not at their feet: the camera's height is worked out from where it is
        local okp, x, y, z = N("ENTITY::GET_ENTITY_COORDS", "h,b->v3", ped, true)
        local up = okp and z and a[3] + W.eye - z or W.eye - 1.0
        if okp and x then
            from = { x, y }
        end
        if cam >= 0 then
            N("CAMERA::ATTACH_CAM_TO_ENTITY", "i32,h,v3,b->", cam, ped, 0.0, 0.0, up, true)
            N("CAMERA::POINT_CAM_AT_ENTITY", "i32,h,v3,b->", cam, ped, 0.0, 10.0, up - 0.5, true)
            N("CAMERA::SET_CAM_FOV", "i32,f32->", cam, W.fov)
        end
        local e = walk.pts[math.clamp(math.floor(need / W.grid) + 1, 1, n)]
        log("walk: from (%.0f, %.0f, %.1f) to (%.0f, %.0f, %.1f), camera %.1f m above the character's origin, heading in %s",
            a[1], a[2], a[3], e[1], e[2], e[3], up, walk.rad and "rad" or "deg")
        walk.on, walk.t0 = true, now_s()
    end)), "getting ready to walk", 0, name)
    add(guarded(function(_)
        if walk.on and now_s() - step_t0 < W.lead_s then
            return false
        end
        local ped = player_ped()
        local okp, x, y = N("ENTITY::GET_ENTITY_COORDS", "h,b->v3", ped or "", true)
        local moved = walk.on and from and okp and x and math.sqrt((x - from[1]) ^ 2 + (y - from[2]) ^ 2) or 0
        check(tag .. ".moving", moved > walk_dist(W.lead_s) * 0.3, string.format("%.1f m from the start after %.0f s", moved, W.lead_s))
        return true
    end), "setting off", W.lead_s, name)
end

-- Per scene: where things are, filled in by its steps.
type SceneState = { spot: any, at: { number }, skip: boolean, cam: any, wet: boolean, cam_tries: number, cam_t: number, own_spot: boolean }

local function scene_steps(sc, si: number): { Step }
    local st: SceneState = { spot = nil, at = { 0, 0, 0 }, skip = false, cam = nil, wet = false, cam_tries = 0, cam_t = 0.0, own_spot = false }
    local steps: { Step } = {}
    local function add(f, text: string, est: number, phase: string?)
        table.insert(steps, { f = f, text = text, est = est, scene = si, phase = phase })
    end
    local function guarded(f) -- a step that does nothing once the scene is skipped
        return function(dt) if st.skip then return true end return f(dt) end
    end
    local function skip_scene()
        st.skip = true
        for _, s in steps do
            s.est = 0
        end
        view.scene_state[si] = "skipped"
    end

    -- 1. place the player, set clock and weather, start streaming the area
    add(once(function()
        view.scene_state[si] = "now"
        stop_drive()
        set_slow(false)
        set_crowd("populated", nil, sc.id)
        drop_camera()
        st.spot = spot_of(sc.spot)
        if not st.spot then
            skip_scene()
            check(sc.id .. ".spot", false,
                sc.spot == "indoor" and "no indoor spot saved yet: walk into a room and press Ctrl+F9"
                or sc.spot == "busy" and "no busy spot saved yet: stand at a busy place and press Ctrl+F10" or "unknown spot")
            return
        end
        local s = st.spot
        st.at = { s.x, s.y, s.z }
        local ped = player_ped()
        if ped then
            N("ENTITY::FREEZE_ENTITY_POSITION", "h,b->", ped, false)
            local ok = N("ENTITY::SET_ENTITY_COORDS", "h,v3,b,b,b,b,f32->", ped, s.x, s.y, s.z, false, false, false, false, 0.0)
            -- read back: a call that raises no error can still have done nothing
            local okp, px, py = N("ENTITY::GET_ENTITY_COORDS", "h,b->v3", ped, true)
            local off = okp and px and math.sqrt((px - s.x) ^ 2 + (py - s.y) ^ 2) or nil
            check(sc.id .. ".teleport", ok and (off == nil or off <= CFG.near.player_m), string.format("(%.1f, %.1f, %.1f), %s",
                s.x, s.y, s.z, off and string.format("now %.1f m away", off) or "not read back"))
            N("ENTITY::FREEZE_ENTITY_POSITION", "h,b->", ped, true)
            N("ENTITY::SET_ENTITY_VISIBLE", "h,b->", ped, false)
            N("ENTITY::SET_ENTITY_INVINCIBLE", "h,b->", ped, true)
            local okpid, pid = N("PLAYER::PLAYER_ID", "->i32")
            if okpid and pid then
                N("PLAYER::SET_PLAYER_INVINCIBLE", "i32,b->", pid, true)
            end
            -- dead from an earlier scene (the action killed the character once, 2026-12-13): bring back
            local okd, dead = N("ENTITY::IS_ENTITY_DEAD", "h,b->b", ped, false)
            if okd and dead then
                N("PED::RESURRECT_PED", "h->", ped)
                N("ENTITY::SET_ENTITY_HEALTH", "h,i32,i32->", ped, 200, 0)
                N("TASK::CLEAR_PED_TASKS_IMMEDIATELY", "h->", ped)
                local _, still = N("ENTITY::IS_ENTITY_DEAD", "h,b->b", ped, false)
                check(sc.id .. ".player_alive", still == false, still == false and "was dead, brought back" or "dead")
            end
            player_held = true
        end

        local ok_clock = N("CLOCK::SET_CLOCK_TIME", "i32,i32,i32,b->", sc.hour, 0, 0, true)
        local ok_pause = N("CLOCK::PAUSE_CLOCK", "b->", true)
        local okh, hour = N("CLOCK::GET_CLOCK_HOURS", "->i32")
        local read = okh and type(hour) == "number" and hour >= 0 and hour < 24
        check(sc.id .. ".clock", ok_clock and ok_pause and (not read or hour == sc.hour),
            string.format("%02d:00 paused, %s", sc.hour, read and string.format("now %02d h", hour) or "not read back"))

        local base = BASE_WEATHER
        local want, wname = base, "base"
        if sc.weather then
            -- a storm uses the weather found to rain, once the probe found one
            local rw = sc.weather == STORM and vise.storage.get("rain_weather") or nil
            want, wname = pick_weather(type(rw) == "string" and { rw } or sc.weather)
        end
        local ok_w = false
        if want then
            ok_w = N("MISC::SET_CURR_WEATHER_STATE", "u32,u32,f32,b->", want, want, 0.0, true)
        end
        N("MISC::_SET_WEATHER_TYPE_FROZEN", "b->", true)
        -- wet weather builds its rain and clouds over time: keep the weather clock running until the
        -- "letting the weather build" step freezes it; dry weather is frozen at once
        st.wet = wname ~= nil and WET[wname] == true
        N("MISC::_SET_WEATHER_TIME_SCALE", "f32->", st.wet and 1.0 or 0.0)
        local _, w_now = weather_now()
        weather_release()
        if sc.puddles then
            N("MISC::_SET_PUDDLE_LEVEL_OVERRIDE", "f32->", sc.puddles)
        else
            N("MISC::_CLEAR_PUDDLE_LEVEL_OVERRIDE", "->")
        end
        if st.wet and want then
            weather_hold.on, weather_hold.hash, weather_hold.got, weather_hold.t = true, want, w_now or want, 0.0
            weather_tick()
        end
        -- the game may map a name to its own type: then the read-back must at least be a type from
        -- the live table (or, without the table, differ from the base weather)
        local types = weather_types
        local took = w_now == want or (sc.weather ~= nil and w_now ~= nil and w_now ~= 0 and w_now ~= base
            and (types == nil or types[w_now] ~= nil))
        setup[sc.id] = { spot = { s.x, s.y, s.z }, cam = s.view and s.view.cam or nil, hour = sc.hour, weather = w_now or 0 }
        check(sc.id .. ".weather", ok_w and took,
            string.format("%s wanted %s, now %s%s", wname or "base", tostring(want), tostring(w_now),
                types and w_now and types[w_now] and (" (" .. types[w_now] .. ")") or ""))

        N("HUD::_SET_HUD_ENABLED", "b->", false)
        local okl = N("STREAMING::LOAD_SCENE_START_SPHERE", "v3,f32,i32->b", s.x, s.y, s.z, CFG.load_radius, 0)
        if not okl then
            check(sc.id .. ".load_scene", false, "start failed")
        end
    end), "moving to the spot, setting clock and weather", 0.5)

    add(guarded(function(_)
        local _, loaded = N("STREAMING::IS_LOAD_SCENE_LOADED", "->b")
        local waited = now_s() - step_t0
        if loaded or waited >= CFG.load_timeout_s then
            N("STREAMING::LOAD_SCENE_STOP", "->")
            check(sc.id .. ".load_scene", loaded == true, string.format("%.1f s", waited))
            return true
        end
        return false
    end), "streaming the area in", 4)

    -- 2. ground the player and place the camera
    add(guarded(once(function()
        local s = st.spot
        local ped = player_ped()
        st.cam = s.view

        local v = st.cam
        st.cam_tries, st.cam_t = 0, 0.0
        -- stream around the camera too, which can sit away from the spot
        N("STREAMING::LOAD_SCENE_START_SPHERE", "v3,f32,i32->b", v.cam[1], v.cam[2], v.cam[3], CFG.load_radius, 0)
    end)), "placing the camera", 0.5)
    -- the camera, tried every half second for up to 5 s (creating it failed now and then, 2026-12-13)
    add(guarded(function(_)
        local v = st.cam
        if not v or cam >= 0 then
            return true
        end
        if now_s() - st.cam_t < 0.5 then
            return false
        end
        st.cam_t = now_s()
        st.cam_tries += 1
        local okc, handle = N("CAMERA::CREATE_CAMERA_WITH_PARAMS", "u32,v3,v3,f32,b,i32->i32",
            CAM_HASH, v.cam[1], v.cam[2], v.cam[3], v.rot[1], v.rot[2], v.rot[3], v.fov, true, 2)
        local exists = false
        if okc and handle and handle >= 0 then
            local _, e = N("CAMERA::DOES_CAM_EXIST", "i32->b", handle)
            exists = e == true
        end
        if exists then
            cam = handle
            N("CAMERA::SET_CAM_ACTIVE", "i32,b->", cam, true)
            local okr = N("CAMERA::RENDER_SCRIPT_CAMS", "b,b,i32,b,b,i32->", true, false, 0, true, false, 0)
            check(sc.id .. ".camera", okr, string.format("(%.1f, %.1f, %.1f) yaw %.1f deg%s",
                v.cam[1], v.cam[2], v.cam[3], math.deg(v.rot[3]),
                st.cam_tries > 1 and string.format(", try %d", st.cam_tries) or ""))
            return true
        end
        if st.cam_tries >= 10 then
            check(sc.id .. ".camera", false, string.format("not created after %d tries (call %s, handle %s) at (%.1f, %.1f, %.1f) rot (%.3f, %.3f, %.3f) fov %s",
                st.cam_tries, tostring(okc), tostring(handle), v.cam[1], v.cam[2], v.cam[3], v.rot[1], v.rot[2], v.rot[3], tostring(v.fov)))
            return true
        end
        return false
    end), "placing the camera", 0.5)
    add(guarded(function(_)
        local _, loaded = N("STREAMING::IS_LOAD_SCENE_LOADED", "->b")
        local waited = now_s() - step_t0
        if loaded or waited >= CFG.view_load_timeout_s then
            N("STREAMING::LOAD_SCENE_STOP", "->")
            log("%s: camera view %s after %.1f s", sc.id, loaded and "loaded" or "not reported loaded, going on", waited)
            return true
        end
        return false
    end), "streaming the camera's view in", 3)
    local settle = sc.settle_s or CFG.settle_s
    add(guarded(wait_s(settle)), "letting the scene settle", settle)
    add(guarded(once(function()
        -- the picture really comes from the scene's camera
        local v = st.cam
        local ok, x, y, z = N("CAMERA::GET_FINAL_RENDERED_CAM_COORD", "->v3")
        local ok2, rx, _, rz = N("CAMERA::GET_FINAL_RENDERED_CAM_ROT", "i32->v3", 2)
        if cam < 0 or not v or not (ok and ok2 and x and rx) then
            return -- no camera: that check has failed already
        end
        local off = math.sqrt((x - v.cam[1]) ^ 2 + (y - v.cam[2]) ^ 2 + (z - v.cam[3]) ^ 2)
        local function apart(a: number, b: number): number
            return math.abs(math.deg((a - b + math.pi) % (2 * math.pi) - math.pi))
        end
        local turn = math.max(apart(rx, v.rot[1]), apart(rz, v.rot[3]))
        check(sc.id .. ".camera", off <= CFG.near.cam_m and turn <= CFG.near.cam_deg, string.format(
            "(%.1f, %.1f, %.1f) yaw %.1f deg; the picture's is %.2f m and %.1f deg off",
            v.cam[1], v.cam[2], v.cam[3], math.deg(v.rot[3]), off, turn))
    end)), "checking the camera", 0)
    if sc.fill_s then
        add(guarded(once(function()
            log("%s: %d people near the spot, filling the street", sc.id, #nearby("PED::GET_PED_NEARBY_PEDS", "h,buf,i32->", -1))
            fill_streets()
        end)), "letting people and traffic fill the street", 0)
        add(guarded(wait_s(sc.fill_s)), "letting people and traffic fill the street", sc.fill_s)
        add(guarded(once(function()
            log("%s: %d people near the spot after filling (the game lists 16 at most)", sc.id,
                #nearby("PED::GET_PED_NEARBY_PEDS", "h,buf,i32->", -1))
        end)), "letting people and traffic fill the street", 0)
    end
    add(guarded(wait_steady(sc.id, CFG.steady.scene_max_s)), "waiting for steady frames", 0)
    if sc.weather then
        -- the step always runs (est 0 for dry weather), so the weather is frozen in every case
        local build = WET[string.lower(type(sc.weather) == "table" and sc.weather[1] or sc.weather)] and CFG.weather_build_s or 0
        add(guarded(function(_)
            if st.wet and now_s() - step_t0 < CFG.weather_build_s then
                return false
            end
            -- dry weather is frozen; wet weather keeps its clock running: frozen, the rain stopped after a
            -- few seconds (2026-12-13). The weather type itself stays frozen either way.
            if not st.wet then
                N("MISC::_SET_WEATHER_TIME_SCALE", "f32->", 0.0)
            else
                local okr, lvl = N("MISC::GET_RAIN_LEVEL", "->f32")
                check(sc.id .. ".rain", okr and lvl ~= nil and lvl > 0.5,
                    okr and lvl and string.format("rain level %.2f", lvl) or "could not read the rain level")
            end
            return true
        end), "letting the weather build up", build)
        if sc.weather == STORM and vise.storage.get("rain_weather") == nil then
            -- no weather known to rain yet: try each for a few seconds, keep the wettest (once; later runs
            -- use it from storage)
            local k, best, best_lvl, t_set = 0, nil, -1.0, 0.0
            add(guarded(function(_)
                local okr, lvl = N("MISC::GET_RAIN_LEVEL", "->f32")
                if k > 0 and now_s() - t_set >= 5.0 then
                    local name = RAIN_PROBE[k]
                    log("weather probe: %s rain level %s", name, okr and lvl and string.format("%.2f", lvl) or "?")
                    if okr and lvl and lvl > best_lvl then
                        best, best_lvl = name, lvl
                    end
                end
                if k == 0 or now_s() - t_set >= 5.0 then
                    k += 1
                    weather_hold.probing = k <= #RAIN_PROBE
                    if k == 1 then
                        N("MISC::SET_RAIN", "f32->", -1.0)
                    end
                    if k > #RAIN_PROBE then
                        local found = best ~= nil and best_lvl > 0.3
                        check(sc.id .. ".rain_probe", found, string.format("wettest: %s (rain level %.2f)", tostring(best), best_lvl))
                        if found then
                            persist("rain_weather", best)
                            local h = vise.joaat(best)
                            N("MISC::SET_CURR_WEATHER_STATE", "u32,u32,f32,b->", h, h, 0.0, true)
                            weather_hold.hash, weather_hold.got = h, h
                            local _, w2 = weather_now()
                            weather_hold.got = w2 or h
                        end
                        return true
                    end
                    local h = vise.joaat(RAIN_PROBE[k])
                    N("MISC::SET_CURR_WEATHER_STATE", "u32,u32,f32,b->", h, h, 0.0, true)
                    local _, w2 = weather_now()
                    weather_hold.hash, weather_hold.got, t_set = h, w2 or h, now_s()
                end
                return false
            end), "finding a weather that rains (once)", 5 * #RAIN_PROBE)
        end
    end

    -- 3. phases
    local prev_crowd = "populated"
    for pi, ph in sc.phases do
        local base_crowd = ph:gsub("_slow$", "")
        local is_slow = ph:sub(-5) == "_slow"
        local name = sc.id .. "." .. ph
        if base_crowd ~= prev_crowd then
            local wait = (base_crowd == "drive" or base_crowd == "walk") and 0
                or (base_crowd == "empty") and CFG.clear_s
                or CFG.settle_s
            local what = base_crowd == "empty" and "clearing the area"
                or base_crowd == "drive" and "getting ready to drive"
                or base_crowd == "walk" and "getting ready to walk"
                or (prev_crowd == "empty" and "letting people and traffic come back" or "changing the crowd")
            add(guarded(once(function() set_slow(false); set_crowd(base_crowd, st.at, sc.id) end)), what, 0, name)
            if base_crowd == "drive" then
                drive_steps(add, guarded, st, sc.id, name, sc)
            elseif base_crowd == "walk" then
                walk_steps(add, guarded, skip_scene, st, sc.id, name, CFG.walk, sc.measure_s or CFG.measure_s)
            end
            if base_crowd == "empty" then
                -- keep clearing while it settles: cars that were outside the radius or mid-despawn
                local last_clear = 0.0
                add(guarded(function(_)
                    local e = now_s() - step_t0
                    if e - last_clear >= CFG.clear_every_s then
                        last_clear = e
                        clear_all(st.at)
                    end
                    return e >= wait
                end), what, wait, name)
                add(guarded(once(function()
                    log("%s: %d car(s) and %d people near the spot after clearing", sc.id,
                        #nearby("PED::GET_PED_NEARBY_VEHICLES", "h,buf->"), #nearby("PED::GET_PED_NEARBY_PEDS", "h,buf,i32->", -1))
                end)), what, 0, name)
            else
                add(guarded(wait_s(wait)), what, wait, name)
            end
            prev_crowd = base_crowd
        end
        if is_slow then
            add(guarded(once(function() set_slow(true, name) end)), "slowing time down", 0, name)
            add(guarded(wait_s(CFG.slow_settle_s)), "slowing time down", CFG.slow_settle_s, name)
        end
        local length = sc.measure_s or (base_crowd == "drive" and CFG.drive.measure_s) or CFG.measure_s
        if sc.measure_s and (base_crowd == "empty" or is_slow) then
            length = CFG.measure_s -- a longer measure is not for the empty street
        end
        add(guarded(measure(name, si, length, sc.shot and ph == "populated")),
            base_crowd == "drive" and "measuring while driving" or "measuring", length, name)
        if base_crowd == "drive" or base_crowd == "walk" and pi == #sc.phases then
            add(guarded(once(stop_drive)), base_crowd == "walk" and "end of the walk" or "parking the car", 0, name)
        end
        if is_slow then
            add(guarded(once(function() set_slow(false) end)), "back to normal speed", 0, name)
            add(guarded(wait_s(1)), "back to normal speed", 1, name)
        end
    end
    add(once(function()
        set_slow(false)
        set_crowd("populated", nil, sc.id)
        if not st.skip then
            view.scene_state[si] = "done"
        end
    end), "scene done", 0)
    return steps
end

local function finish_run(text: string)
    view.active = false
    view.finished_at = now_s()
    view.finished_text = text
end

local function build_run(): { Step }
    local steps: { Step } = {}
    -- before anything: wait until the game draws steadily (shaders or pipelines may still compile)
    table.insert(steps, { scene = 0, est = CFG.steady.window_s, text = "waiting for the game to finish compiling",
                          f = wait_steady("start", CFG.steady.start_max_s) })
    for si, sc in SCENES do
        for _, s in scene_steps(sc, si) do
            table.insert(steps, s)
        end
    end
    table.insert(steps, { scene = #SCENES + 1, est = 0, text = "putting everything back", f = once(function()
        for _, phase in idle_cam_phases do
            check(phase:match("^[^.]+") .. ".idle_cam", false, "the idle camera was on screen during " .. phase)
        end
        check("idle_cam", #idle_cam_phases == 0,
            #idle_cam_phases == 0 and "never seen while measuring" or ("seen in " .. table.concat(idle_cam_phases, ", ")))
        restore()
        persist("checks", checks)
        persist("setup", setup)
        marker("done", "run")
        finish_run("All scenes measured. The benchmark closes the game now.")
        log("run finished")
    end) })
    return steps
end

local autorun_started = false

-- Whether vi-bench started this game, on its copy of the saves. The plugin says it about once a second, so a
-- reloaded script learns it too. Without the plugin, or with a VISE that has no events, it stays false.
local vibench_session = false
if vise.events then
    vise.events.on("vibench.session", function(_)
        if not vibench_session then
            vibench_session = true
            log("started by vi-bench: keys and tokens count")
        end
    end)
end

local function start_run(why: string, set: string?, pick: string?)
    set = set and (SET_ALIAS[set] or set)
    scene_set_name = (set and SETS[set]) and set or "long"
    SCENES = scene_set(scene_set_name)
    if pick then
        local picked, warn = scene_pick(pick)
        for _, w in warn do
            log("scenes: %s", w)
        end
        if #picked > 0 then
            SCENES = picked
            scene_set_name = "scenes"
        else
            log("scenes '%s': none known, playing the %s set", pick, scene_set_name)
        end
    end
    checks, setup = {}, {}
    persist("checks", checks) -- the last run's must not pass for this one's
    persist("setup", setup)
    idle_cam_phases = {}
    view.scene_state = {}
    view.phase_state = {}
    view.panel_w = 0
    view.active = true
    view.finished_at = -1
    run = build_run()
    survey_weather() -- logs the live weather types once, for choosing scene weather
    step_i, step_t0 = 1, now_s()
    marker("begin", "run", { why = why, scenes = #SCENES, set = scene_set_name })
end

----------------------------------------------------------------------------------------------------
-- On-screen checklist (top right; runners put their own overlays top left). Sized from the screen
-- height, which the vi-bench agent plugin sends ("vibench.viewport"); without the plugin the game's
-- own resolution is used. Fonts are copied into <scripts>\vibench by bench.py prepare.

local screen = { w = 0, h = 0, from_plugin = false, label = "" }
local fonts = { size = 0, body = nil :: number?, bold = nil :: number? }
local hud_ok = vise.ui ~= nil and vise.ui.available()
local hud_drawn_at = -10.0
local heartbeat_at = -10.0
local fps = { last = -1.0, ema = 0.0 }

if vise.events then
    vise.events.on("vibench.viewport", function(p)
        if type(p) == "table" and type(p.w) == "number" and type(p.h) == "number" and p.w > 0 and p.h > 0 then
            screen.w, screen.h, screen.from_plugin = p.w, p.h, true
            if type(p.label) == "string" then
                screen.label = p.label
            end
        end
    end)
end

local function ensure_fonts()
    if screen.h <= 0 then
        return
    end
    local size = math.clamp(math.floor(screen.h * 0.019 + 0.5), 14, 96)
    if size ~= fonts.size then
        fonts.size = size
        fonts.body = vise.ui.load_font("vibench/segoeui.ttf", size)
        fonts.bold = vise.ui.load_font("vibench/segoeuib.ttf", size)
        if not fonts.body then
            log("no font at <scripts>\\vibench\\segoeui.ttf (run bench.py prepare): the checklist uses the small default font")
        end
    end
end

local function mmss(s: number): string
    s = math.max(0, math.floor(s + 0.5))
    return string.format("%d:%02d", s // 60, s % 60)
end

local function phase_text(name: string): string
    local ph = name:match("%.(.+)$") or name
    return PHASE_TEXT[ph] or ph
end

-- The lines of the panel: { text, colour, bold, indent, mark } (mark: "done", "now", "todo", "skip", nil).
local GOLD = { 1.0, 0.82, 0.3 }
local WHITE = { 1, 1, 1 }
local GREEN = { 0.55, 0.9, 0.55 }
local GREY = { 0.62, 0.62, 0.62 }
local ORANGE = { 1.0, 0.6, 0.3 }
local RED = { 1.0, 0.45, 0.4 }

local function panel_lines(t: number)
    local L = {}
    local function line(text, colour, bold, indent, mark)
        table.insert(L, { text = text, c = colour, bold = bold, indent = indent or 0, mark = mark })
    end
    local spin = ({ "|", "/", "-", "\\" })[(math.floor(t * 4) % 4) + 1]
    line(screen.label ~= "" and screen.label or "vi-bench benchmark", GOLD, true)

    if not view.active then
        line(view.finished_text, GREEN, true)
        line("Hands off until the game has closed.", GOLD, false)
        return L, nil
    end

    local cur = run and run[step_i]
    local elapsed = now_s() - step_t0
    local left_step = cur and math.max(0, cur.est - elapsed) or 0
    local left_total = left_step
    if run then
        for i = step_i + 1, #run do
            left_total += run[i].est
        end
    end
    local total = 0
    if run then
        for _, s in run do
            total += s.est
        end
    end
    local progress = total > 0 and math.clamp(1 - left_total / total, 0, 1) or 0
    -- one segment per scene, as long as its share of the run's time (skipped scenes keep a sliver)
    local segs = {}
    if run then
        local est, done_in = {}, {}
        for i, st in run do
            if st.scene <= #SCENES then
                est[st.scene] = (est[st.scene] or 0) + st.est
                if i < step_i then
                    done_in[st.scene] = (done_in[st.scene] or 0) + st.est
                elseif i == step_i then
                    done_in[st.scene] = (done_in[st.scene] or 0) + math.min(st.est, elapsed)
                end
            end
        end
        local sum = 0
        for si = 1, #SCENES do
            est[si] = math.max(est[si] or 0, total * 0.02)
            sum += est[si]
        end
        local x0 = 0
        for si = 1, #SCENES do
            local frac = est[si] / math.max(sum, 1e-6)
            local state = view.scene_state[si] or "todo"
            table.insert(segs, { x = x0, w = frac, state = state,
                                 fill = state == "now" and math.clamp((done_in[si] or 0) / est[si], 0, 1) or 0 })
            x0 += frac
        end
    end
    progress = segs
    line(string.format("About %s left  ·  step %d of %d", mmss(left_total), step_i, run and #run or 0), WHITE, false)

    -- What is happening right now, with its own countdown.
    if cur then
        local what = cur.text
        if cur.phase then
            what = what .. ": " .. phase_text(cur.phase)
        end
        local cd = cur.est >= 1 and string.format("  %d s", math.ceil(left_step)) or ""
        if cur.est >= 1 and left_step <= 0 then
            cd = "  waiting for the game"
        end
        line("Now: " .. what .. cd .. "  " .. spin, WHITE, true)
    end

    -- Scenes: the current one with its phases, the others on one line each.
    for si, sc in SCENES do
        local state = view.scene_state[si] or "todo"
        local cond = string.format("%02d:00, %s", sc.hour, weather_text(sc.weather))
        local colour = state == "done" and GREEN or state == "now" and WHITE or state == "skipped" and ORANGE or GREY
        local text = string.format("%d. %s  (%s)", si, sc.title or sc.id, cond)
        if state == "skipped" then
            text ..= sc.spot == "indoor" and "  skipped: no room saved (Ctrl+F9 in a room)"
                or sc.spot == "busy" and "  skipped: no spot saved (Ctrl+F10 at a busy place)"
                or sc.spot == "boat" and "  skipped: no spot saved (Ctrl+F11 on a boat)"
                or sc.spot == "fastroad" and "  skipped: no road saved (Ctrl+F12 on the road)" or "  skipped"
        end
        line(text, colour, state == "now", 0, state == "skipped" and "skip" or state)
        if state == "now" then
            for _, ph in sc.phases do
                local name = sc.id .. "." .. ph
                local ps = view.phase_state[name]
                if not ps and cur and cur.phase == name then
                    ps = "now"
                end
                local pc = ps == "done" and GREEN or ps == "now" and WHITE or GREY
                local extra = ""
                if ps == "now" and cur and cur.text:sub(1, 9) == "measuring" then
                    extra = string.format("  measuring, %d s left", math.ceil(left_step))
                elseif ps == "now" then
                    extra = "  getting ready"
                end
                line(phase_text(name) .. extra, pc, ps == "now", 1, ps or "todo")
            end
        end
    end

    local fails = 0
    local last_fail = nil
    for k, v in checks do
        if not v.ok then
            fails += 1
            last_fail = k
        end
    end
    if fails > 0 then
        line(string.format("%d check(s) failed, last: %s (details in vise.log)", fails, tostring(last_fail)), RED, false)
    end
    if fps.ema > 0 then
        line(string.format("Live: %.0f fps  (%.1f ms per frame)", 1000 / fps.ema, fps.ema), GREY, false)
    end
    line("Hands off: don't touch keyboard, mouse or pad  ·  Ctrl+F8 stops", GOLD, false)
    return L, progress
end

if hud_ok then
    vise.ui.on_hud(function()
        local t = now_s()
        if fps.last > 0 then
            local d = (t - fps.last) * 1000
            if d > 0 then
                note_frame(t, d) -- a frame of a second and more too: that is what "not steady" looks like
            end
            if d > 0 and d < 1000 then
                fps.ema = fps.ema > 0 and (fps.ema * 0.95 + d * 0.05) or d
            end
        end
        fps.last = t
        if screen.h <= 0 then
            return
        end
        if not view.active and (view.finished_at < 0 or t - view.finished_at > 8) then
            return
        end
        if (view.hide_until or -1) > t then
            hud_drawn_at = t -- hidden for a screenshot: keep the plugin's panel away too
            return
        end
        local lines, progress = panel_lines(t)
        local body, bold = fonts.body, fonts.bold or fonts.body
        local size = fonts.size > 0 and fonts.size or 13
        local lh = size * 1.3
        local pad = size * 0.8
        local indent = size * 1.6
        local box = size * 0.55
        local w = 0
        for _, l in lines do
            local tw = vise.ui.measure_text(l.text, l.bold and bold or body)
            w = math.max(w, tw + l.indent * indent + (l.mark and (box + size * 0.5) or 0))
        end
        w = math.max(w, screen.h * 0.36, view.panel_w)
        view.panel_w = w
        local bar_h = progress and size * 0.5 or 0
        local h = #lines * lh + pad * 2 + (progress and (bar_h + size * 0.4) or 0)
        local margin = screen.h * 0.02
        local x, y = screen.w - w - pad * 2 - margin, margin
        vise.ui.draw_rect(x, y, w + pad * 2, h, 0.03, 0.04, 0.06, 0.78, size * 0.3)
        local cy = y + pad
        for i, l in lines do
            local lx = x + pad + l.indent * indent
            if l.mark then
                local by = cy + (lh - box) * 0.5
                if l.mark == "done" then
                    vise.ui.draw_rect(lx, by, box, box, GREEN[1], GREEN[2], GREEN[3], 1, 2)
                elseif l.mark == "now" then
                    local a = 0.55 + 0.45 * math.abs(math.sin(t * 3))
                    vise.ui.draw_rect(lx, by, box, box, GOLD[1], GOLD[2], GOLD[3], a, 2)
                elseif l.mark == "skip" then
                    vise.ui.draw_rect(lx, by, box, box, ORANGE[1], ORANGE[2], ORANGE[3], 0.8, 2)
                else
                    vise.ui.draw_rect(lx, by, box, box, 0.5, 0.5, 0.5, 0.35, 2)
                end
                lx += box + size * 0.5
            end
            vise.ui.draw_text(lx, cy, l.text, l.c[1], l.c[2], l.c[3], 1, l.bold and bold or body)
            cy += lh
            if i == 2 and progress then
                -- progress under the "time left" line: one segment per scene, green once done, gold
                -- (pulsing, filling up) while it runs, orange when skipped, grey still to come
                local gap = math.max(2, size * 0.15)
                local by = cy + size * 0.1
                for _, sg in progress do
                    local sx = x + pad + w * sg.x
                    local sw = math.max(1, w * sg.w - gap)
                    local r = bar_h * 0.5
                    if sg.state == "done" then
                        vise.ui.draw_rect(sx, by, sw, bar_h, GREEN[1], GREEN[2], GREEN[3], 0.95, r)
                    elseif sg.state == "skipped" then
                        vise.ui.draw_rect(sx, by, sw, bar_h, ORANGE[1], ORANGE[2], ORANGE[3], 0.8, r)
                    else
                        vise.ui.draw_rect(sx, by, sw, bar_h, 0.25, 0.25, 0.3, 0.9, r)
                        if sg.state == "now" then
                            local a = 0.6 + 0.4 * math.abs(math.sin(t * 3))
                            vise.ui.draw_rect(sx, by, math.max(bar_h, sw * sg.fill), bar_h, GOLD[1], GOLD[2], GOLD[3], a, r)
                        end
                    end
                end
                cy += bar_h + size * 0.4
            end
        end
        hud_drawn_at = t
    end)
end

----------------------------------------------------------------------------------------------------

local res_asked_at = -1.0

vise.on_tick(function(dt)
    flush_pending()
    if not vise.native.available() then
        return
    end
    local t = now_s()

    -- Screen size without the plugin: the game's resolution, asked once.
    if hud_ok and not screen.from_plugin and screen.h <= 0 and view.active and res_asked_at < 0 then
        res_asked_at = t
        local bw, bh = buffer.create(16), buffer.create(16)
        local ok = N("GRAPHICS::GET_ACTUAL_SCREEN_RESOLUTION", "buf,buf->", bw, bh)
        if ok and buffer.readi32(bh, 0) > 0 then
            screen.w, screen.h = buffer.readi32(bw, 0), buffer.readi32(bh, 0)
            log("screen size from the game: %dx%d", screen.w, screen.h)
        end
    end
    if hud_ok then
        ensure_fonts()
    end
    -- Tell the plugin the checklist is up, so its own panel steps aside.
    if hud_ok and vise.events and t - hud_drawn_at < 1.5 and t - heartbeat_at >= 1.0 then
        heartbeat_at = t
        vise.events.emit("vibench.hud", { drawing = true })
    end

    local ctrl = vibench_session and vise.input.is_down(VK_CONTROL)
    if ctrl and vise.input.just_pressed(VK_F8) then
        if run then
            log("stopped by user")
            restore()
            marker("abort", "run")
            run = nil
            finish_run("Stopped with Ctrl+F8.")
        else
            start_run("key")
        end
    end
    if ctrl and vise.input.just_pressed(VK_F9) then
        if vise.input.is_down(VK_SHIFT) then
            vise.storage.remove(INDOOR_KEY)
            log("indoor spot forgotten")
        else
            save_view_spot(INDOOR_KEY, "indoor")
        end
    end
    if ctrl and vise.input.just_pressed(0x7A) then -- F11
        if vise.input.is_down(VK_SHIFT) then
            vise.storage.remove(BOAT_KEY)
            log("boat spot forgotten")
        else
            save_view_spot(BOAT_KEY, "boat")
        end
    end
    if ctrl and vise.input.just_pressed(0x7B) then -- F12
        if vise.input.is_down(VK_SHIFT) then
            vise.storage.remove(FASTROAD_KEY)
            log("fast road spot forgotten")
        else
            save_view_spot(FASTROAD_KEY, "fastroad")
        end
    end
    if ctrl and vise.input.just_pressed(VK_F10) then
        if vise.input.is_down(VK_SHIFT) then
            vise.storage.remove(BUSY_KEY)
            log("busy spot forgotten")
        else
            save_view_spot(BUSY_KEY, "busy")
        end
    end

    -- Save a spot once per token, without keys.
    if vibench_session and SAVESPOT_TOKEN and not run and vise.storage.get("savespot_done") ~= SAVESPOT_TOKEN and player_ped() then
        local which = SAVESPOT_TOKEN:match("^(%a+):") or "busy"
        local key = ({ busy = BUSY_KEY, busyadd = BUSY_LIST_KEY, boat = BOAT_KEY, indoor = INDOOR_KEY,
                       fastroad = FASTROAD_KEY })[which]
        persist("savespot_done", SAVESPOT_TOKEN)
        if key then
            save_view_spot(key, which, SAVESPOT_TOKEN:match("^%a+:([%a_]+):"))
        else
            log("savespot: unknown spot '%s'", which)
        end
    end

    -- Start once per token, when the player exists (in the world).
    if vibench_session and AUTORUN_TOKEN and not run and not autorun_started and vise.storage.get("autorun_done") ~= AUTORUN_TOKEN then
        if player_ped() then
            autorun_started = true
            persist("autorun_done", AUTORUN_TOKEN)
            -- the token may start with the set: "short-<stamp>" or "long-<stamp>", or with a plan's own
            -- scenes after the set: "long.scenes=fast_drive,street_crowd:empty_slow-<stamp>"
            start_run("autorun " .. AUTORUN_TOKEN, AUTORUN_TOKEN:match("^(%a+)[%-%.]"),
                AUTORUN_TOKEN:match("^%a+%.scenes=([%w_:+,]+)%-"))
        end
    end

    apply_every_tick()
    drive_tick()
    walk_tick()
    weather_tick()

    if run then
        local step = run[step_i]
        if step.f(dt) then
            step_i += 1
            step_t0 = now_s()
            if step_i > #run then
                run = nil
            end
        end
    end
end)

vise.on_unload(function(_)
    if run then
        restore()
    end
end)

log("loaded; %d scenes; Ctrl+F8 runs them, Ctrl+F9 saves the indoor spot; checklist %s; autorun token %s",
    #SCENES, hud_ok and "on" or "off (no UI bridge)", tostring(AUTORUN_TOKEN) .. "; scenes version " .. SCENES_VERSION)
