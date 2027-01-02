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
    -- action: a stage built from nothing far out at sea, where the game has no people, traffic or roads of its own.
    -- Everything is placed one by one by its handle, held still, and the action follows a timetable (STAGES below).
    -- `spots` are tried in order: the first with water under the whole stage and no road within `road_m` is used.
    stage = { spots = { { 6000.0, -3000.0 }, { 9000.0, -3000.0 }, { 6000.0, 3000.0 }, { -2500.0, -13000.0 }, { -11000.0, -3000.0 } },
              road_m = 700.0, spot_s = 12, at_once = 6, tries = 3, piece_s = 20, build_s = 120,
              sink = 0.9,             -- how deep the floor's containers sit in the water
              sea = 1,                -- how rough the sea is, 0 to 12
              look_s = 3,             -- wait after each group of pieces before its frame time is logged
              slower = 3.0,           -- the full stage this many times slower than the bare one: something is wrong
              lod_m = 600 },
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
    -- the synthetic scenes, a set of their own: a platform out at sea, built four ways, each for one kind of load. The drive is first, so that nothing it loads is there already; the action last: it leaves smoke behind.
    { id = "synthetic_drive", title = "Synthetic drive", spot = "sea", hour = 13, set = "synthetic",
      stage = "drive", phases = { "action" }, measure_s = 40, shot = "action" },
    { id = "synthetic_crowd", title = "Synthetic crowd", spot = "sea", hour = 17, set = "synthetic",
      stage = "crowd", phases = { "action" }, measure_s = 30, shot = "action" },
    { id = "synthetic_lights", title = "Synthetic lights", spot = "sea", hour = 22, set = "synthetic",
      stage = "lights", phases = { "action" }, puddles = 0.6, measure_s = 30, shot = "action" },
    { id = "synthetic_action", title = "Synthetic action", spot = "sea", hour = 19, set = "synthetic",
      stage = "action", phases = { "action" }, measure_s = 40, shot = "action" },
}

-- The platform at sea, in metres from its spot: x to the right, y away from the camera, z above the deck. Everything
-- is fixed: change a number and older results don't compare any more (raise SCENES_VERSION).
local DECK = {
    box = { w = 2.66, l = 12.22, h = 2.82 }, -- a shipping container (2.65 x 12.20 x 2.82), its origin at the bottom
    cols = 14, rows = 5,                     -- the floor: 37 x 61 m
    boxes = { "prop_am_container_01a", "prop_am_container_batten_01a", "prop_am_container_bilgeco_01a",
              "prop_am_container_boxtrax_01a", "prop_am_container_jetsam_01a", "prop_am_container_landocorp_01a",
              "prop_am_container_navitrak_01a" },
    car_models = { "banshee", "sultan", "granger", "dominator", "burrito" },
    -- people: the first `ped_kinds` of these that the game has
    ped_kinds = 16,
    ped_models = { "a_m_y_aa_genpop_casual_mixed_mid_00", "a_f_y_aa_genpop_casual_mixed_mid_00", "a_m_x_aa_genpop_casual_mixed_mid_00",
                   "a_f_x_aa_genpop_casual_mixed_mid_00", "a_m_x_aa_tourist_casual_mixed_low_00", "a_f_x_aa_tourist_casual_mixed_low_00",
                   "a_m_x_aa_daywear_casual_mixed_mid_00", "a_f_x_aa_daywear_casual_mixed_mid_00", "a_m_y_aa_genpopcuban_casual_mixed_mid_00",
                   "a_f_x_aa_genpopcuban_casual_mixed_mid_00", "a_m_x_aa_localdaywear_casual_mixed_mid_00", "a_f_x_aa_localdaywear_casual_mixed_mid_00",
                   "a_m_y_aa_tourist_casual_mixed_mid_00", "a_f_x_aa_touristdaywear_casual_mixed_mid_00", "a_m_y_aa_nightlife_casual_mixed_mid_00",
                   "a_f_y_aa_nightlife_casual_mixed_mid_00", "a_m_x_aa_speedwaycrowd_casual_mixed_mid_00", "a_f_x_aa_speedwaycrowd_casual_mixed_mid_00",
                   "ci_up_mmcops_m_00", "ci_up_mmcops_f_00", "ie_copsc_m_00", "ie_copsc_f_00" },
    blast = 0, scale = 1.2,                  -- an explosion's type (a grenade) and size
    weapon = "weapon_assaultrifle",
    light_m = 9.0, light_power = 25.0,       -- how far a coloured light reaches, and how strong it is
}

-- Small things that stand together: { model, x, y, z, heading }; sizes are known, so what is on a table stands on it.
local KITS = {
    cafe = { { "prop_am_table_02a", 0, 0, 0, 0 }, { "prop_am_chair_fold_01a", -0.75, 0, 0, 90 }, { "prop_am_chair_fold_01a", 0.75, 0.1, 0, -80 },
             { "prop_am_cup_paper_01a", -0.2, 0.1, 0.75, 0 }, { "prop_am_food_burger_meal_01a", 0.12, -0.1, 0.75, 20 },
             { "prop_am_soda_ecola_can_01a", 0.2, 0.22, 0.75, 0 }, { "prop_am_ashtray_01a", -0.12, -0.22, 0.75, 0 } },
    snack = { { "prop_am_table_03a", 0, 0, 0, 0 }, { "prop_am_chair_dated_01a", -0.1, -0.7, 0, 180 }, { "prop_am_chair_dated_02a", 0.1, 0.7, 0, 10 },
              { "prop_am_food_box_pizza_01a", -0.2, 0, 0.75, 15 }, { "prop_am_cup_plastic_01a", 0.2, 0.15, 0.75, 0 },
              { "prop_am_cup_paper_ecola_01a", 0.3, -0.15, 0.75, 0 }, { "prop_am_food_hotdog_01a", 0.1, -0.2, 0.75, 40 } },
    lounge = { { "prop_am_lounger_01c", -0.5, 0, 0, 0 }, { "prop_am_lounger_05a", 0.6, 0.1, 0, 8 }, { "prop_am_beach_bag_01a", 0.05, -0.9, 0, 30 },
               { "prop_am_beach_bucket_02a", 0.1, 0.8, 0, 0 }, { "prop_am_soda_cbd_can_01a", 0.05, -0.5, 0, 0 } },
    drinks = { { "prop_am_con_crate_01a", 0, 0, 0, 5 }, { "prop_am_beer_barracho_pack_03a", -0.25, 0.2, 0.9, 10 }, { "prop_am_beer_patriot_pack_02a", 0.25, 0.2, 0.9, -15 },
               { "prop_am_beer_logger_pack_01a", 0.2, -0.25, 0.9, 40 }, { "prop_am_cup_paper_stack_01b", -0.2, -0.25, 0.9, 0 }, { "prop_am_ice_bucket_02a", 0.85, 0.1, 0, 0 },
               { "prop_am_beer_helles_pack_03a", -0.85, -0.1, 0, 75 } },
    works = { { "prop_am_worklight_02a", 0, 0.6, 0, 180 }, { "prop_am_toolbox_04a", -0.6, -0.1, 0, 25 }, { "prop_am_roadcone_01a", 0.8, 0.2, 0, 0 },
              { "prop_am_roadcone_02a", 0.7, -0.6, 0, 0 }, { "prop_am_jerrycan_01a", 0.1, -0.4, 0, 60 }, { "prop_am_bucket_04b", -0.7, 0.6, 0, 0 } },
    rubbish = { { "prop_am_rub_cardboard_15a", -0.4, 0.3, 0, 20 }, { "prop_am_rub_cardboard_12a", 0.6, 0.4, 0, 70 }, { "prop_am_box_cardboard_05a", 0.5, -0.4, 0, 15 },
                { "prop_am_rub_litter_03a", 0, -0.6, 0, 0 }, { "prop_am_rub_litter_07a", -0.6, -0.7, 0, 0 }, { "prop_am_rub_beer_pack_01a", 0, -0.1, 0, 50 } },
    boxes = { { "prop_am_pallet_01a", 0, 0, 0, 0 }, { "prop_am_box_cardboard_06a", -0.2, 0.25, 0.15, 90 }, { "prop_am_box_cardboard_11a", 0.05, -0.35, 0.15, 95 },
              { "prop_am_box_cardboard_03a", 0, 0.2, 0.79, 10 }, { "prop_am_box_cardboard_02a", 0.9, 0.1, 0, 35 }, { "prop_am_barrel_brooks_01a", -0.95, -0.2, 0, 0 } },
    music = { { "prop_am_speaker_07a", -0.8, 0.2, 0, 0 }, { "prop_am_speaker_stage_01b", 0.1, 0.3, 0, 0 }, { "prop_am_guitar_amp_01a", 0.1, 0.3, 0.67, 0 },
              { "prop_am_guitar_stand_01a", 0.9, 0.1, 0, 0 }, { "prop_am_stage_light_01a", 0.2, -0.5, 0, 180 } },
    -- glass, polished metal and lamps
    jewels = { { "prop_am_jewel_counter_w_08a", 0, 0, 0, 0 }, { "prop_am_jewel_bust_01a", -0.5, 0, 0.91, 0 }, { "prop_am_jewel_bust_02a", 0, 0.05, 0.91, 0 },
               { "prop_am_jewel_mirror_01a", 0.5, 0, 0.91, 0 }, { "prop_am_light_floor_torchiere_01a", 1.15, 0.1, 0, 0 } },
    cabinet = { { "prop_am_cabinet_display_03a", 0, 0.2, 0, 0 }, { "prop_am_bedroom_mirror_01a", -1.3, 0, 0, -20 }, { "prop_am_light_floor_club_box_01a", 1.3, 0, 0, 0 } },
    bar = { { "prop_am_jewel_counter_w_01c", 0, 0, 0, 0 }, { "prop_am_bar_display_spirits_01b", -0.5, 0, 0.9, 0 }, { "prop_am_champagne_bleuterd_cooler_01a", 0.2, 0, 0.9, 0 },
            { "prop_am_drinkable_champagne_glass_01a", 0.45, -0.1, 0.9, 0 }, { "prop_am_drinkable_champagne_glass_02a", 0.6, 0.05, 0.9, 0 },
            { "prop_am_light_table_02a", 0.85, 0, 0.9, 0 } },
    lamps = { { "prop_am_light_floor_club_shade_01a", -0.7, 0, 0, 0 }, { "prop_am_light_floor_palm_lamp_01a", 0, 0.4, 0, 0 }, { "prop_am_light_floor_lamp_05a", 0.7, 0, 0, 0 },
              { "prop_am_light_cone_01a", 0, -0.6, 0, 0 } },
}
local SINGLES = { "prop_am_bin_01a", "veg_pot_areca_palm_sml_01", "prop_am_sign_aframe_01a", "prop_am_barrel_brooks_01b", "veg_pot_birdofparadise_sml_01",
                  "prop_am_roadcone_01b", "prop_am_bin_06a", "prop_am_box_cardboard_bighouse_stack_01a", "veg_pot_bougainvillea_sml_01", "prop_am_bucket_05a" }
local LITTER = { "prop_am_rub_litter_01a", "prop_am_rub_litter_02b", "prop_am_rub_litter_04a", "prop_am_rub_litter_05a", "prop_am_rub_cardboard_flat_01a",
                 "prop_am_food_burgerwrapper_01a", "prop_am_soda_ecola_can_01a_open", "prop_am_cup_paper_sprunk_01a" }
local CRATES = { "prop_am_crate_wood_03a", "prop_am_barrel_pile_01a", "prop_am_pallet_stack_01a", "prop_am_crate_wood_05a",
                 "prop_am_pallet_box_02b", "prop_am_crate_wood_02a", "prop_am_con_crate_02a", "prop_am_pallet_bag_01b" }

-- What people do, by scenario number: the game's own, on the spot. All are about as busy as each other.
local CHEER = { m = { 0x739EC644, 0x2D4B22B4 }, f = { 0xA9227024 } }
local DANCE = { m = { 0x2D4B22B4, 0x24B4D1A8, 0x7801796B, 0x6BDDE801, 0xAF92DD46, 0x7785B0CE, 0xC3ED327F, 0x739EC644 },
                f = { 0xA9227024, 0xC8C29E86, 0x562CB17D } }

-- Lasting effects, by the number of the explosion that makes them (seen one by one, 2026-12-31): none of them breaks anything.
local FX = { steam = 8, flame = 9, water = 10, smoke = 13, gas = 14, firework = 21, plume = 36, violet = 59, sparks = 61, fountain = 63 }
-- A layout with nothing happening; each below fills in its own.
local function layout(cam)
    local S = {
        cam = cam, props = {} :: { any }, cars = {} :: { { number } }, spare_cars = {} :: { { number } }, peds = {} :: { { number } },
        helis = {} :: { any }, heli_mid = { 0.0, 32.0 }, lights = {} :: { { number } }, acts = DANCE,
        first_s = 2.0, every_s = 2.0, order = {} :: { number }, burn_s = 14.0, blast_every_s = 1.0, n_blasts = 0, blasts = {} :: { { number } },
        shots_per_s = 0, guns = {} :: { { number } }, marks = {} :: { { number } }, rehearse_s = 8, calm_s = 0,
        fx = {} :: { { number } }, -- { x, y, z, which effect, every so many seconds, the first time }
    }
    for _, p in { { "prop_am_barge_02a", -34.0, 34.0, -1.4, 0 }, { "prop_am_barge_01a", 35.0, 30.0, -1.4, 0 }, { "prop_am_crane_dock_04b", 12.0, 82.0, -3.0, 0 } } do
        table.insert(S.props, p)
    end
    return S
end
local function put(S, m: string, x: number, y: number, z: number, head: number)
    table.insert(S.props, { m, x, y, z, head })
end
local function fx(S, what: string, x: number, y: number, z: number, every: number, first: number)
    table.insert(S.fx, { x, y, z, FX[what], every, first })
end
local function put_kit(S, kit: string, x: number, y: number, head: number)
    local c, s = math.cos(math.rad(head)), math.sin(math.rad(head))
    for _, p in KITS[kit] do
        put(S, p[1], x + p[2] * c - p[3] * s, y + p[2] * s + p[3] * c, p[4], head + p[5])
    end
end

local STAGES = {}
-- Plants of as many kinds as possible, without their "veg_": low ones, and trees for the tops of the walls.
local PLANTS, TREES = {} :: { string }, {} :: { string }
for m in string.gmatch([[
bush_bougainvillea_med_01 grass_wildgrass_med_01 bush_juniper_sml_01 tree_yucca_sap_01 tree_palm_sabal_sap_01 tree_palm_areca_sap_01
bush_rosemary_med_01 pot_philodendron_sml_01 tree_frangipani_med_01 bush_flax_yellow_lrg_01 grass_sml_01 tree_boxelder_maple_sap_03
bush_flax_orange_lrg_01 pot_aglaonema_med_01 tree_dracaena_sml_01 bush_croton_sml_01 bush_fern_med_04 weed_arrowhead_flower_01
weed_plantmix_tall_01 grass_clump_ur_med_01 weed_greenmix_01 pot_plaster_plantmix_lrg_01 bush_cordyline_pink_01 weed_drymix_01
grass_tropical_lush_01 pot_ear_med_01 grass_pampas_wild_lrg_04 bush_ear_sml_01 grass_graze_tall_01 grass_pampas_lrg_03 pot_flwr_arrng_lrg_01
tree_dragon_fruit_med_02 pot_ficus_vari_med_01 bush_oleander_white_sml_01 weed_ragweed_med_01 pot_plantmix_sml_01 bush_agave_lrg_01
grass_clump_sml_dry_01 bush_fern_nest_lrg_01 pot_laurel_lrg_03 pot_spider_med_01 grass_tropical_lush_tall_01 bush_reeds_med_02
pot_mango_sml_01 bush_poinsettia_sml_01 tree_beech_sap_01 bush_hydrangea_med_01 bush_cat_tail_med_01 pot_fan_palm_lrg_01 bush_broad_01
pot_birdofparadise_sml_01 grass_pampas_ur_med_01 bush_leafy_lrg_01 pot_floral_med_01 weed_arrowhead_tall_01 bush_dry_thin_01
pot_leafy_lrg_01 grass_tall_thin_dry_01 grass_lrg_01 grass_dry_lrg_01 bush_aloe_med_01 bush_copperleaf_med_01 grass_tropical_dry_sml_01
weed_greenmix_tall_01 bush_buddleia_sml_01 pot_snakeplant_lrg_01 pot_croton_sml_01 pot_fern_med_02 pot_areca_palm_sml_01
grass_arrowfeather_01 tree_maple_sap_05 pot_bouquet_med_03 tree_yucca_med_01 pot_palm_sabal_sml_01 pot_bougainvillea_sml_01
pot_plantmix_lrg_01 pot_crepemyrtle_med_01 grass_drymix_med_01 pot_flwr_arrng_sml_01 grass_pampas_sml_01 bush_fern_low_01
grass_pampas_dry_med_01 bush_flax_red_lrg_01 bush_mangrove_low_03
]], "%S+") do
    table.insert(PLANTS, "veg_" .. m)
end
for m in string.gmatch([[
tree_palm_royal_med_02 tree_palm_thatch_sml_01 tree_palm_areca_sap_06 tree_palm_date_sml_01 tree_palm_fan_med_01 tree_lime_med_01
tree_red_mangrove_med_01 tree_sycamore_sml_01 tree_palm_coconut_sml_01 tree_orange_med_01 tree_black_mangrove_sap_01 tree_baldcypress_sap_01
tree_mango_med_01 tree_button_mangrove_med_01 tree_maple_thin_01 tree_palm_bottle_lrg_01 tree_maple_med_02 tree_eucalyptus_sap_01
tree_black_mangrove_med_01 tree_bamboo_med_01 tree_pigeonplum_sml_01 tree_palm_bismarck_lrg_01 tree_maple_sap_01 tree_palm_windmill_med_01
tree_eucalyptus_med_01 tree_banana_sml_01 tree_palm_sabal_med_01 tree_slv_buttonwood_med_01 tree_cal_juniper_med_01 tree_fallen_pine_01
tree_apple_med_01 tree_tabebuia_white_sml_01 tree_banyan_sml_01 tree_palm_travellers_med_01 tree_pine_sand_med_02 tree_butternut_sml_01
tree_red_mangrove_sap_01 tree_pigeonplum_med_01 tree_fiddlewood_sml_01 tree_banana_med_02
]], "%S+") do
    table.insert(TREES, "veg_" .. m)
end
-- What the drive goes past, up to 2.4 x 2.4 x 4.5 m: names without their "prop_am_", split up when the road is drawn up.
-- The first `common` of them come again and again, each of the others once: something new to load in every row.
local ROADSIDE = [[
barrel_crushed_01a table_coffee_modshop_01a barrel_gang_kolt_pile_02a menu_stand_palookagrande_01a
gym_vending_machine_01a drinks_trolley_yhotel_01a wood_plank_ky35_02a_pile cargo_air_01d toll_payment_01a apiary_01d
mailbox_res_13a inspectionchamber_01a box_cardboard_fruit_pile_01a veg_tree_mahogany_sap_02
kiosk_fastfood_service_01a sign_jackofhearts_valet_01a grocery_baked_01a instrument_stand_01a rob_drawers_secure_01b
veg_bush_flax_red_lrg_01 bollard_20a veg_pot_windmill_palm_marina_01 box_cardboard_pile_06a veg_crop_caladium_sml_04
sign_mascot_esp_aligator_01a bucket_food_02a veg_pot_roses_int_03 pressurewasher_industrial_01a
modshop_shelf_carparts_03a evac_chair_01a gym_tyre_01a military_crate_01a sign_parking_mirror_01a
modshop_magazines_01a menu_stand_cantaloupe_01a soccer_goal_mini_01a tank_gas_cage_02a
produce_box_m_pineapple_pile_01a construction_sacks_01a boogie_board_stack_01a cutter_vinyl_01a metal_table_01b
shelf_metal_wire_01e shopping_basket_01b light_beacon_01a gaspump_ron_01a workbench_wood_02a
menu_stand_buckingham_01a beach_bucket_01a sign_construction_01a sign_exhibition_01a inflatable_weiner_01a
gym_rack_power_02a veg_grass_sawgrass_lush_07 sign_parking_valet_01a statue_classical_02a veg_pot_cannabis_int_01
garden_fountain_01a fridge_nm16_apt_1_01a crate_wood_02a bed_bunker_01a shelf_metal_15a
sign_nb_lel_02_parkingzone_01a bfun_tray_waiter_01b still_moonshine_01a waiter_station_02a bbq_smoker_01a
cage_pet_01a sewing_01a table_makeup_01a menu_stand_cherenkovblu_02a stool_shoe_01a cart_mail_01b bench_wood_03a
bread_crate_01b shelf_forecourt_01a trolley_junk_01a veg_crop_chives_hyd_01 counter_cafe_02a gym_treadmill_01a
rob_safe_large_keypad_01a sign_garage_01a gym_fly_machine_01a light_floor_lamp_05a veg_tree_palm_areca_sap_01
veg_grass_pm_01 produce_crate_l_pineapple_01a chair_plastic_04b veg_crop_basil_hyd_01 veg_pot_succulent_sml_01
barrel_tethered_01a con_bag_player_airport_real_01a menu_stand_quarters_01a drinks_trolley_01a farm_tarp_rolled_01a
dumpster_plastic_01b con_tolet_01a cereal_box_row_01a lamp_jewel_01a table_dinner_01a fuel_can_01a tube_cardboard_01a
turfbale_01a table_drawing_01a table_console_louisxv_01a parasol_hotdogs_01a light_airport_rotatingbeacon_01a
sign_direction_01a chair_metal_13a weight_platetree_01a barrel_wood_01a metro_tickets_01a produce_stall_l_dragon_01a
drink_display_bigchug_01a bag_inspector_knickers_01a lounger_shade_01a tileadhesive_bag_01a
veg_pot_nursery_bag_lrg_01 diy_stock_01a desk_office_laptop_01a bin_07a monitor_medical_01a shelf_unit_02a
shelf_lowrider_tyres_01a display_magazine_02a weight_bench_01d table_river_01a tank_gas_06b satellite_dish_04a
vending_water_01a cart_metal_01a cabinet_filing_04a trophy_business_01a bedroom_mirror_01a veg_pot_avocado_sml_01
coldstorage_shelf_01a cctv_camprison_01a veg_pot_bougainvillea_sml_02 rob_vault_practice_01a dyno_console_02a
table_wicker_02a toy_figurine_09a com_cash_trolley_01a table_03a navlight_02a stand_dips_01a
box_cardboard_firework_empty_02a veg_pot_flwr_arrng_med_02 water_fountain_05a club_nine1nine_statue_01a
produce_box_m_orange_pile_01a chiller_snacks_01a locker_tr_sby_01b veg_pot_can_sml_01 box_fabric_02a flightcase_01a
light_cone_01a orn_anchor_01a ship_stand_01a rub_tyre_mx_pile_01b wheel_balancer_01a barrel_plastic_04a
artisan_display_15a shelf_plastic_02b bin_tw7 produce_crate_m_pineapple_01a rub_chair_plastic_01a cannon_mortar_01a
barrier_metal_01b target_comp_06a clock_grandfather_01a pallet_fruit_box_01a baits_05a rack_clothes_02a
chair_manager_01a con_bag_player_fish_cooler_01a gaspump_xero_01a mobile_bargin_bin_01a veg_crop_potato_med_01
trafficbarricade_01a bar_pump_01a racing_stand_mxbike_01a paperroll_stacked_04a tool_cabinet_01a
int_storage_shelf_01d orn_sugarfish_01a homeless_tent_03a military_cargo_04a rob_safe_reinforced_medium_01a
veg_pot_topiary_long_med_01 lsd_apparatus_02a veg_hedge_l_2m_01 tool_impactbox_03a bench_wait_03a parking_valet_03e
mag_rack_02a veg_grass_clump_sml_dry_01 crate_wood_vintage_01b produce_crate_l_orange_01a rack_wood_snake_02a
kitchen_cupboard_safehouse_01a military_gabion_01a produce_crate_l_potato_01a chair_hair_02a saxophone_stand_01a
chair_office_sn42_01b mic_recording_01a bin_shred_01a waiter_tray_stand_01a sign_rv_parking_r_01a cabinet_display_03a
drum_display_01a menu_stand_viva_01a washer_ind_01a utilitypole_floodlight_01a veg_pot_snakeplant_int_07
veg_pot_flowerdead_int_02 menu_stand_11a sofa_ratan_01a_2s garden_ornament_bird_02a dryer_ind_01a wateringcan_01a
lounger_30f chess_rook_01a step_roller_01a cutter_plasma_01a veg_pot_leafy_lrg_01 veg_bush_copperleaf_med_01
laundry_cart_01a crate_water_01a menu_stand_honfleur_01a terrarium_reptile_01a bollard_parking_02a
fish_rod_display_01a veg_crop_peas_med_03 con_crate_02a menu_stand_pompanobistro_01a rumot_int_p1_bathpanel slant_02a
paddlingpool_02a bench_garden_02a drawers_unit_01g pallet_tyres_01a target_wildwest_03a stall_fruit_03f
menu_stand_swampysal_01a barrel_metal_arrow_01a kitchroll_m_stack_01a rob_vault_trolley_01a shelves_wood_mod_01a
steps_airport_01a roadcone_light_02a veg_tree_palm_support_med_01 orn_horse_01a pallet_box_panels_01a
light_table_urn_06a veg_pot_grass_tall_lrg_01 curtain_ky27b_bar_01a tool_generator_02a stand_loan_01a
veg_pot_bamboo_int_01 parking_meter_01a table_side_18a sofa_foam_01a_1s produce_stall_l_avacado_01a
sign_ambrosiaracewaypark_01a dispenser_juice_01a freezer_empty_genic_01a sign_sn_01b_nealandsimms_01a
sign_election_krever_b_01b portobog_01a sign_tourist_fh_shl_goldmine_01a light_heatlamp_01a sign_wyattmotors_01b
juice_bottle_row_02b veg_pot_spider_med_01 veg_pot_bromeliad_int_01 cabinet_kitchen_01a com_station_firstaid_01a
pot_roman_01a hairhood_01a coupe_cypher_bumperrear_01a fishing_bucket_01a veg_bush_fern_nest_lrg_01
fridge_nb15b_hot1b_01a headboard_01a light_floor_task_01a light_table_task_02a chess_knight_01a
basketball_bin_rewards_01a con_crate_myways_01a shelf_com_magazine_01a pallet_box_09a utilitypole_top_02a
table_barrel_01a sign_menu_mrsb_01a beach_safety_sign_01a bridgelight_01a veg_pot_parsley_int_01 cross_trainer_01
offroad_tyres_02a produce_pallet_blueberry_01a veg_pot_areca_palm_sml_01 produce_stall_l_watermelon_01a
mobile_disp_stand_01a pallet_turf_01a locker_luggage_01a desk_cheap_02b cutoffsaw_01a tool_tablesaw_01a
dumpster_scrap_02b gaspump_globe_01a bin_biohazard_01a target_griffin_02a veg_pot_spider_sml_01 rub_tyre_05a
locker_01a gaspump_ltd_01a conv_shelf_ind_01b birdcage_01a pedcrossing_01a con_cardboard_heist_bag_01a
chargingpoint_01a scrap_truck_fender_01a con_bag_player_shopping_01a fan_stand_01b inflatable_flamingo_01a
folder_stack_02a bar_ice_01a box_cardboard_bighouse_stack_01a table_operating_01a basketball_hoop_01d
veg_pot_fern_lrg_02 counter_retail_08a garden_ornament_flamingo_02a bbq_sink_01a laundry_bag_01a
sign_showhome_cellerica_01a shelf_storage_01a menu_stand_poppyscakes_01a display_bank_01a welder_01a
speaker_stage_02a cage_pallet_01a viewingscope_01a sign_spin_xerogas_01a pallet_beer_02a printer_03a pallet_tub_02b
tyre_new_01b cutout_male_tw10stp_01a rod_rack_02a rope_spool_01a veg_hedge_l_cyl_low_01 screen_bowling_01a
shelf_com_03c veg_pot_yucca_int_01 microwave_01a bridge_control_04a creditcard_machine_01a roll_paper_large_01a
con_cash_box_carry_01a sign_spingy_01a display_food_02a scrap_car_axle_01a chess_bishop_01a
kitchen_cupboard_ky35_sink_01a chiller_drinks_01a veg_bush_aloe_med_01 construction_bag_sawdust_01a
sign_apocrycoin_01a veg_pot_plantmix_sml_03 produce_pallet_strawberry_01a churn_01a com_shelving_01b
barbell_squat_castiron_01a veg_pot_bouquet_int_02 veg_pot_ear_sml_01 barrier_concrete_03a fridge_half_01a
veg_hedge_l_corner_02 jewel_counter_w_01c rack_plastic_rodent_01a veg_tree_dracaena_sml_01 wheelbarrow_01a
veg_pot_monstera_int_01 bucket_04b veg_bush_cactus_cereus_med_02 clutter_clipboard_01a barrel_gang_kolt_02a
veg_bush_yellow_daisy_low_01 lounger_bed_01a table_plastic_folding_01a utility_caddy_covered_02b clutter_storage_02a
popcorn_machine_01a sock_stock_01a garden_shelves_01a display_energy_drink_01a table_coffee_24b racing_speaker_01a
rope_crate_01a compressor_03a table_convention_01a veg_pot_fern_med_02 haybale_01a equipment_para_box_01a
painting_easel_02a lobstertrap_01a lectern_01a table_makeup_stool_01a monitor_crt_01a chair_metalpatio_02a
shelf_autoproducts_01a con_crate_lockup_01a onions_pallet_01a bathroom_shelving_02a fence_wood_res_11a
sign_mascot_thc_hotdog_01a veg_pot_parlourpalm_int_02 rob_safe_reinforced_large_01a grocery_row_2m_01a
clutter_boxes_12a sign_tourist_01a storage_cabinet_01a chess_queen_01a worklight_gen_01a aircon_portable_01a
utilitypole_tension_fixing_01a laundrybasket_01a racing_drag_light_01a extinguisher_02a barrier_noentry_01a
mannequin_arm_01a rub_fire_damaged_chair_01a rubbish_motel_table_02 cutout_henshaw_01a veg_bush_oleander_pink_sml_01
light_floor_club_box_01a veg_bush_ivy_bo_dead_round_mid_01 jerrycan_01a veg_pot_moneytree_sml_01 gasmeter_01a
sign_forsale_garage_01a vase_06a clutter_workshop_08d sculpture_artisan_02a ie_prosthetic_leg_01a target_zombie_01a
veg_bush_brush_dead_med_01 display_dvd_01a veg_pot_fern_sml_01 orn_fish_02a menu_stand_finfarm_01a luggage_03b
scrap_truck_grill_01a veg_coral_pipesponge_single_01 vending_fridge_01a tshirts_rack_01a sign_sale_01a utensils_01b
sign_restaurant_01a xraybox_01a clutter_commercial_02a veg_pot_tree_sap_med_01 veg_pot_dead_med_02
light_floor_palm_lamp_01a gaspump_vintage_02a vertical_monitor_lcd_01a emr_01a veg_pot_birdsofpara_int_05
bed_medical_sn34_hsp_1_01b lotto_counter_01a drum_conga_01a sign_jr_center_01a marina_power_01a patio_heater_03a
menu_stand_yellowjack_01a con_chest_lockup_01a table_modern_02a wood_planks_01a table_garden_03a bin_fastfood_01a
pathlight_06a vacuum_industrial_01a int_shelf_filler_01a veg_pot_concrete_empty_rect_01 cupboard_plastic_01a
veg_pot_spider_lrg_01 lotto_stand_01a trolley_narrow_01a lamp_magnifying_01a art_plane_01a postcard_rack_mar03_01a
phonebox_03a veg_pot_banana_int_01 drink_dispenser_bigchug_01a barrel_metal_01a rub_sofa_03a modshop_carparts_01a
pallet_pile_01a parasol_sprunk_01a veg_bush_monstera_med_01 cctv_pole_06a chair_wood_09b lobster_boxes_01a
barrel_biohazard_01a table_display_cloth_01a tshirt_stock_01a veg_tree_palm_sabal_sap_01 menu_stand_snowbird_01a
farm_pallet_stackedpots_01b cleaning_trolley_01a knife_block_01a veg_pot_fan_palm_med_01 boogie_board_01a
bench_pew_01a farm_trough_01b veg_coral_anemone_01 sandbag_01d piano_bench_01a dumpster_02b charcoal_bbq_fireking_01a
veg_pot_plantmix_med_02 outboard_motor_03a fridge_chest_01a cart_shopping_02a fan_03b postcard_rack_01a
barrier_rope_01c veg_pot_saw_palmetto_sml_01 sign_parking_spl_rural_01a produce_crate_l_corn_01a
fridge_finalchapter_01a tool_trolley_stickered_01a truck_sack_01a gumball_02a turnstile_01a drying_rack_01a
veg_pot_bottle_med_01 pc_tower_02a shelf_book_01a lowrider_tyre_new_01b rub_shelves_01b sign_spin_sale_01a
table_massage_01a table_metal_01a con_crate_pallet_01a produce_crate_l_grapes_01a statue_lion_01a
sign_homeforsale_01a prison_personalbox_01a magazine_rack_02a bin_int_05a trafficdrum_01b rub_tyre_pile_05a
cabinet_drinks_01a ship_keelblock_01a jukebox_01a veg_bush_oleander_white_sml_01 produce_crate_s_watermelon_01a
fencetech_rail_09_1m garden_ornament_ball_02a cabinet_office_01a coolbox_raptorade_01a stereo_01a
veg_pot_flwr_arrng_sml_01 antenna_06b bar_fridge_05a iron_board_01a sign_hollowearth_book_01a skylight_02a
barrel_pile_02a fishingnet_crate_02a sweet_disp_01b water_raine_pallet_01a grocery_chips_display_02a bed_crib_01a
trolley_hotel_nb13b tv_10a mb_avarus_bar_01a sign_peacock_playhouse_01a menu_stand_hightidehotel_01a
veg_bush_bougainvillea_med_02 tank_welder_oxy_01a vials_crate_01a arcade_game_hunting_01a con_railings_03b
light_table_club_box_01a alligator_stuffed_01a binbag_03a veg_pot_orchid_int_03 hotel_fridge_01a
veg_pot_birdofparadise_med_01 chair_wicker_08a veg_bush_rosemary_med_01_dead box_packets_01a
veg_pot_ficus_vari_med_01 lifering_01a upright_bench_01a wardrobe_01a veg_pot_mango_sml_01 beachball_01a
conv_crisps_rack_01b sign_rosabetzplaza_01a chair_stool_40a shelf_supermarket_01b menu_stand_cassava_01a
veg_crop_cornstlaks_med_02 rob_lockbox_yacht_01a produce_sack_potato_01a menu_standing_vitelotte_01a
leaflets_tourism_01a mailbox_01a whiskey_stock_02a menu_stand_capriclub_01a produce_crate_l_banana_01a
lat_pulldown_01a sun_glass_stand_01a sign_car_stand_01a engine_hoist_02a table_paints_01a veg_pot_zamioculous_int_01
fishing_table_gutting_02a veg_bush_broad_01 car_battery_charger_01a livestock_feeder_01a veg_hedge_l_sqr_01
coupe_cypher_bumperfront_01a super_furia_seat_01b con_bag_player_scuba_01a tool_drawer_stickered_01b
hardcase_carry_01a veg_bush_fern_sml_02 square_pillar_01a rack_metal_rodent_01a menu_stand_cousincarlos_01a
mats_bin_01a light_floor_torchiere_04a pu_player_armour_01a veg_tree_palm_royal_stump_01 spirit_row_03a
stock_grocery_01a shelf_bamboo_02a incline_weight_bench_01a cooker_02a copier_01a mannequin_01b plasticpipe_coil_01a
cereal_stack_01a veg_pot_palm_sabal_sml_01 sign_mall_03a storage_comp_01a marina_bin_01a produce_crate_l_avacado_01a
parking_valet_fitzg_01a partition_office_01a tyre_racing_02a rub_chair_arm_01a produce_stall_l_coconut_01a
sign_mazebank_01a light_airport_guard_01a atm_conv_01a exercise_bike_01a concrete_slabs_01a menu_stand_ochre_01a
barrel_brooks_01a fridge_wyman_scrapyard_01a box_cardboard_bighouse_02a veg_bush_flax_orange_lrg_01
veg_pot_fan_palm_lrg_01 shredder_02a coatrack_02a produce_stall_l_pepper_01a sign_beachrose_01a fridge_02a
produce_crate_s_orange_pile_01a bed_medical_01b bbq_01a training_foam_box_45cm veg_pot_sago_palm_med_02_fm
strut_compressor_01a shelf_display_01a wheelchair_folded_01a curtain_int101_mot1_01b shelf_fruit_02a
barrel_waterbutt_01a rack_wood_rodent_01a washing_machine_02a watercooler_01a bedtray_01a rub_oven_01a
trophy_generic_05a trolley_cart_01a feed_reptile_03a veg_hedge_ixora_2m_02 chips_pallet_01a platform_01a
drinks_dispenser_02a drink_dispenser_slushsquatch_01a roadcone_02b grocery_soda_display_01a veg_pot_monstera_sml_01
art_vase_01a statue_deepeyes_01a racing_marker_02a veg_pot_birdofparadise_sml_01 golf_bag_01b
readymealcontainter_medical_01a table_fastfood_01a worklight_03a coolbox_fish_01a sign_mascot_qc_icecream_01a
thrift_shelving_03c tennis_balllobber_01a barrier_light_01a display_tobacco_01b camera_reflector_01a bench_18a
sign_private_02a bag_imogens_whisper_01a carwash_sign_01b box_cardboard_medwaste_01a arcade_game_faile_01a globe_01a
desk_wood_01a cement_bags_01c cement_mixer_01a tickets_kiosk_amloco_01a keg_01a light_studio_01a flipflop_rack_01a
barrier_warning_board_01c chair_leather_01a sign_nm19_clb_joh_01a veg_pot_bouquet_med_03 tool_rake_01a
shelves_glass_01a digger_bucket_01a glassstillage_01b veg_pot_crownofthorns_sml_01 barrel_exp_01b
sign_road_rooster_01e menu_stand_obistro_01a pallet_floortiles_01a roof_hooksafety_01a chair_arm_11a
produce_box_m_apple_pile_01a bucket_youtool_01a tool_table_01a wine_displayrack_01a crate_mail_gopostal_02a
airport_trolley_02a veg_pot_aglaonema_med_01 lamp_surgery_01a trolley_porter_01b veg_bush_scrub_med_01 tv_stand_01a
bed_double_04a light_floor_vanity_01a beach_storage_01b turfbale_tube_01a sign_pollo_diablo_01a wine_row_03b
rub_scrap_02a menu_stand_hlh_01a shelf_storage_tarp_01 soda_pack_05a conv_crisp_shelf_01a bench_ap_01a
veg_pot_majesty_palm_int_02 orn_figurine_05a rub_cardboard_flat_04b produce_stall_l_mango_01a
garden_ornament_mushroom_01a sofa_ratan_corner_01a menu_stand_filo_01a chair_barber_02a table_checkers_01a
veg_pot_crepemyrtle_med_01 veg_pot_topiary_long_sml_01 menu_stand_massimo_01a breezeblock_02c trafficlight_15a
table_ornate_02a menu_stand_cleaves_01a cutout_gator_mar03_01a pallet_soda_01a toy_teddy_01a tool_press_02a
networkbox_01a veg_pot_croton_int_01 fan_desk_02a music_stand_01a dumpster_biohazard_01a veg_crop_cabbage_med_03
coffee_filter_02a cupboard_kitchenmessy_sink_01a chess_king_01a table_spiritual_01a piano_01a veg_seagrass_manatee_02
box_cardboard_13b scale_medical_01a sign_farmaccess_01a veg_pot_sunflower_lrg_01 aircon_l_10a medical_chartholder_01a
work_desk_01a produce_stall_l_potato_01a golf_tee_sign_01a bench_shop_surf_01a trolley_flatbed_02b
veg_pot_moneytree_lrg_01 bar_display_spirits_02a tool_drawer_01a chair_gaming_01a veg_pot_moneytree_int_02
scrap_pickup_bed_01b bowling_ball_box_01a arcade_game_04a basket_material_01a bowling_pin_box_02a
veg_bush_poinsettia_sml_01 shelf_clothes_01a recycle_cardboard_01a wood_partition_01c paper_bag_01a
sign_management_01a rum_stock_01a produce_crate_m_watermelon_01a freezer_empty_glacier_01a tool_vacuum_02a
aircon_m_01d dj_desk_01a stall_empty_02a tunnel_fire_sign_01a light_airport_taxiway_01a pallet_medwaste_01a
veg_bush_flax_red_med_01 bollard_drivein_01b electricbox_55a ac_ejectionseat_01a veg_pot_peacelily_int_01
veg_crop_cornstalks_med_01 lighthouse_bulb veg_pot_croton_med_01 military_ordnance_04a barbell_squat_urethane_01a
menu_table_08a terrarium_01b chair_deck_01a rub_fridge_02a tool_topchest_01d car_jack_01a weight_squat_01a
scrap_truck_engine_01b drinks_dispenser_hotel_01b counter_food_hot_02a veg_pot_floral_lrg_01
tunnel_sprinkler_sign_01a rod_tripod_01a tequila_cazafortunas_box_open veg_pot_ficus_sml_01 monitor_lcd_01j
drinks_minibar_nb15b_01a chair_office_11a light_table_box_02a kettle_urn_01a marina_storebox_01a streetlight_23a
pallet_stack_01b veg_crop_sugarcane_sap_01_single self_service_till_01a veg_bush_kudzu_bo_dry_round_mid_01
sign_quincygriffin_01a tanning_booth_01a outboard_rack_04a orn_skull_alligator_01a oil_drain_tank_01a desk_jewel_01a
light_table_02a parasol_03c veg_pot_bonsai_int_01 veg_coral_elkhorn_01_ps compost_01a produce_stall_l_banana_01a
veg_pot_metal_empty_rect_01 veg_bush_ivy_bo_dry_round_mid_01 extinguisher_airport_01a screen_privacy_01c
stand_squat_01a bag_doctors_01a clothes_bag_01a gaspump_247_01a conv_fridge_01a sign_tipping_porter_01a
washing_basket_03a barrel_oildrum_rack_01a chair_waiting_01a table_hipster_01a veg_crop_strawberry_giant_01
veg_pot_geo_empty_01 pallet_rooftiles_01b vodka_stock_01a tool_mitresaw_01b toolbox_05a inflatable_floatie_01a
scrap_car_engine_v8_01a veg_pot_saw_palmetto_med_01 vending_cigarettes_01a vase_bamboo_01a sign_wetfloor_02a
trafficpaddle_01a trolley_cutterplasma_01a table_glass_01a sign_carwash_02a veg_grass_pampas_ur_med_01
tunnel_telephone_sign_01a paint_tub_01a table_wood_07a clothes_horse_01a kiosk_airport_checkin_01a blender_01a
table_console_02a produce_sack_onion_01a construction_bag_01a art_browser_01a hardcase_rifle_01a clutter_food_02a
pullup_bar_02a floorlight_04a candy_disp_02a safety_box_l_01a wire_basket_03b bin_aligator_01a shelf_trolley_01a
freezer_unit_01c box_polystyrene_pile_01a trolley_luggage_01b veg_tree_palm_support_sml_01 liquor_stock_combo_02a
box_cardboard_flat_01a petfood_furries_03a menu_stand_generic_01a garden_ornament_seahorse_01a
veg_coral_pipesponge_01 gurney_01a scrap_car_susp_01a sweet_jar_01b dimez_tshirt_01a sign_spin_tattoo_01a
rail_points_01a scrap_truck_susp_01b shelf_book_res_01a roof_coop_pigeon_01a guitar_amp_02a tv_display_mount_01a
food_condiments_02a sun_lotion_display_01a decoration_fan_01a wine_stock_01a sand_blaster_01a boat_decoration_01a
cctv_monitor_01a sign_tw10_09_letter_o barbell_benchpress_castiron_01a menu_stand_bluelobster_01a tikiman_01a
birdbath_01a shelf_wood_02a shelf_metal_spider_01a shelf_wood_modular_01b gnome_02a storage_shelf_03d
beer_disp_pallet_01a weathervane_01a pallet_bag_01b car_control_alignment_01a table_coffee_ky35_01a light_search_01a
lime_bags_01a beer_stock_04e firepit_03a beachball_box_01a veg_pot_laurel_med_01 orn_dancer_01a veg_pot_dead_sml_02
garden_flower_01b champ_gros_poulet_bottle_18l_01a rub_bike_01a candelabra_01a cement_blocks_03a bin_soiled_01a
light_pineapple_lamp_01a drum_kit_01a orn_plates_sb01_01a statue_horse_01a veg_pot_areca_palm_med_01
veg_pot_areca_int_01 barrel_plastic_crushed_01a chair_ornate_01a veg_bush_croton_sml_01 ice_dispenser_01a
water_station_01a statue_skunkape_01a barrier_plastic_02a bucket_jackhearts_01a feedbag_01e furnset02_wardrobe_01b
hardcase_assaultrifle_01a table_wood_cafe_01a drinks_globe_01a parachute_rack_01a menu_stand_cafe_peacock_01a
statue_mermaid_02a rub_washer_01a bin_medical_01a jerrycan_exp_01a bread_shelf_01a speaker_04a
veg_pot_nursery_bag_sml_01 trolley_cage_01a sign_hypercarsale_01a aircon_s_14a runway_sign_08d
tool_trolley_pinstripes_01a barbell_deadlift_urethane_01a groundpipe_01a logcluster_01a shelf_eznuts_01a
veg_coral_groovedbrain_01 clutter_filing_01a menu_stand_mimosa_01a trolley_painting_01b veg_pot_ear_med_01
camera_studio_desk_01a menu_stand_luccianos_01a fan_floor_01a grill_commercial_02a fan_misting_01a
veg_pot_plantmix_lrg_04 fence_rails_09c_nc veg_hedge_l_cyl_01 table_blocks_01a box_spider_01a target_criminal_03a
tool_survey_01a drawer_ky44_01a sign_ranger_01a chair_camping_02a vending_coffee_01a veg_pot_leafy_med_01
orn_rooster_01a locker_missingtourist_01a light_table_club_shade_01a dryer_01a parasol_ecola_01a server_05a
tool_sawhorse_01a stand_iv_01a scrap_car_bumper_01d box_cardboard_citrus_fruit_01a doghouse_01a microphone_stand_02a
veg_bush_flax_orange_med_01_cut veg_pot_aspidistra_int_01 carwash_ticket_01a menu_stand_piecesfish_01a
menu_stand_shoreline_01a drivethrough_intercom_01a guitar_stand_01a food_bag_l_01a cage_chicken_01b
veg_pot_hedge_lrg_02 lamp_candle_01a orn_spiritual_crystal_grid_01a sign_homeforsale_caminos_01a clutter_paint_01a
weight_rack_01a sign_evergreenmalldirection_02a tank_reptile_01b sign_tikitrader_01a art_sculpture_01c
ps_cabinet_display_01a table_dressing_01a veg_pot_succulent_lrg_01 menu_stand_atlantis_01a con_bag_player_dwnply_01a
crate_metal_01a sign_y_hotel_01a equipment_diving_02a roof_pipe_01a grocery_soda_pack_01a
sign_golf_distancemarker_01a shoe_box_1m_02a display_jeweller_01c sign_canoe_rentals_01a sign_noparking_01a
paperroll_02b display_target_deer_01a table_plastic_01a veg_pot_metal_empty_square_01 barrel_brazier_01a
veg_coral_staghorn_01 light_table_cube_01a chair_modern_14b trolley_carwash_01a military_crate_carry_02a
veg_pot_anthurium_int_01 tv_ariel_01a barbell_01b barbell_hipthrust_urethane_01a bucket_cleaningsup_01a
tub_stackable_01b garden_hose_02a table_picnic_07a pressurewasher_electric_01a veg_ocean_giant_clam_01
veg_tree_beech_sap_01_fall trolley_medical_01a rob_safe_medium_keylock_01a sign_leisure_entrance_01a
insulation_roll_01a veg_pot_ear_lrg_01 chiller_retail_05a veg_tree_slash_sap_02 mailbox_rural_02a piano_keyboard_02b
scrap_truck_seat_01a veg_tree_baldcypress_sap_01 pc_01a desk_office_06a kitchen_cupboard_nb15b_01a table_dining_10c
veg_bush_flax_yellow_med_01 sign_erisbasketballcourt_01a veg_pot_bouquet_sml_01 basket_plastic_01d bread_rack_01a
chair_tattoo_01a menu_stand_cheeky_mutineer_01a helmet_dive_01a mopbucket_01a bank_heist_securitybox_01a
scrap_parts_alternatorscrate_01a trolley_servery_01a shelf_com_w_04b concrete_blocker_01a
veg_pot_concrete_empty_sqr_01 stepladder_07a studio_equipmentcart_01a atm_05b fencetech_wood_10_1m vending_soda_01a
veg_pot_bucket_flwr_01_static chair_canvas_01a fire_suppress_cage_01a veg_pot_bucket_med_01 reading_glass_stand_01a
veg_bush_topiary_med_01 produce_crate_l_dragon_01a sign_election_henshaw_b_01b airwater_02a shelf_end_stand_03a
oven_convection_01a veg_pot_empty_round_01 veg_pot_topiary_ball_med_02 coffee_machine_03a
barbell_deadlift_castiron_01a bench_int_09a menu_stand_dominion_01a jewel_desk_w_08a cctv_camera_07a bin_airport_01a
stage_light_02b coffee_grinder_01a sign_forsale_01a sack_coffee_01d bucket_shit_01a trophy_joh_03a fence_bamboo_01a
guitar_acoustic_01a table_side_small_08a tool_drillpress_01a curtain_nb24_gym_01a shelf_1m_grocery_01a
tool_bandsaw_01a barrier_impact_05a chair_dated_02a clutter_desk_03a bin_cleaners_01a farm_horsefeeder_01a
tank_scuba_01b bin_gasstation_01a torch_jewel_01a table_cocktail_01a roof_vent_12a defibrillator_02a atm_generic_02a
anchor_01b floorcleaner_01a vending_snacks_01a produce_crate_l_watermelon_01a coolbox_01a chair_rocking_01a
rail_buffer_01a racing_bale_01a bag_jonny_tung_01a racing_stripclock_01a chiminea_01a cart_medical_02a
light_floor_club_shade_01a workbench_metal_01a produce_crate_l_coconut_01a veg_grass_clump_ur_sml_01 rub_table_01a
range_sandbag_01a menu_stand_lazysundae_01a safetyswitch_02a tool_broom_03a veg_pot_flwr_arrng_lrg_02
veg_pot_dracaena_med_01 marina_firehose_01a shopping_bag_05a cabinet_drawers_01a bag_laptop_01a sign_valet_05a
sign_cellericacult_01a veg_pot_palm_grp_med_02 soda_bottle_row_2m_a produce_crate_l_apple_01a sofa_modern_15a
orn_woodenplate_01a bin_paper_03a veg_pot_corn_int_02 lawnmower_03a target_alien_03a sign_gasstation_01c
veg_pot_cannabis_sml_01 clutter_pots_03a cupboard_01a table_parasol_02a crate_plastic_07a sign_promotion_bleuterd_01a
stock_food_01a light_studio_softbox_01a shelf_tyres_02a trophy_beaver_01a sign_rv_parking_l_01a counter_candy_01a
tank_plastic_01a chair_club_01a bin_nm_02a rob_safe_medium_keypad_01a rub_tv_01a veg_coral_searod_01
shelf_tyres_chepalle_01a shelves_wooden_04b display_deli_04a extinguisher_box_01a headstone_07a chair_lifeguard_01a
carpark_entry_01a dsp_basketball_01a mounting_block_01a maitre_stand_02a rub_trash_02c
veg_tree_button_mangrove_sml_01 duct_coil_01a scrap_car_engine_i6_01a veg_pot_laurel_lrg_03 cart_utility_01a
boxtomb_02a deli_counter_01a light_airport_reil_01a flyers_loan_01b orn_flamingo_01a homeless_bed_02a
sofa_bamboo_01a_3s bathtub_nm16_apt1b_01a truck_pallet_01a veg_pot_flowerstand_int_01 rubbish_motel_chest_02
fire_alarm_control_01a scrap_car_seat_01a vacuum_01a sign_open_01a barbell_benchpress_urethane_01a
lsd_equipment_box_01a wiper_floor_01a statue_bird_01a fencetech_metal_causway_01_0m5 veg_pot_snakeplant_lrg_01
bin_recycle_07a pallet_vermiculite_01a shelf_magazine_01a box_cardboard_air_cater_01a orn_modern_02a
warmer_peanut_01a shelf_com_fruit_01a tool_trolley_01a sign_parking_oceanbeach_01a veg_tree_palm_support_lrg_01
veg_bush_kudzu_bo_lush_round_mid_01 rub_fire_damaged_table_01a scrap_car_engine_flat6_01a tv_boxed_01a
inflatable_turtle_01a barrier_metal_tape_01a drawer_nb15b_01a surfboard_03a table_cloth_02b pill_press_02a
dishwasher_02a cabinet_prison_02a server_small_01a box_cardboard_sahara_01a table_metalpatio_02a
light_table_vanity_01a till_02a veg_pot_floral_med_01 scrap_parts_carbatpallet_01a tool_drawer_pinstripes_01b
veg_pot_croton_sml_01 cutout_male_jackhammer_01a hose_stand_01 veg_pot_plaster_plantmix_lrg_01
sugar_alliedcrystal_01b gaspump_arrow_01a ageing_meat_01a rope_drums_01a trolley_hairroller_01a rail_signals_05a
dumpster_plastic_laundry_01a veg_crop_cannabis_med_01_single leg_extension_01a rub_cardboard_01a storage_tub_01b
welder_trolley_02a sign_railroad_02a truck_jack_01a veg_bush_kudzu_bo_dead_round_mid_01 produce_box_m_banana_pile_01a
trolley_drawers_01a rub_beer_pack_01a target_fruit_02a display_keyring_01a light_airport_stopbar_01a
camera_digital_04a mop_01a veg_grass_wiregrass_sml_01_ps drawer_plastic_01a desk_metal_01a veg_pot_monstera_lrg_01
sofa_24a_2s barrel_crushed_01c cargo_air_03d apiary_01b mailbox_res_09a box_cardboard_fruit_pile_04a
rob_drawers_secure_01a bollard_04a box_cardboard_pile_04a bucket_food_01a veg_pot_roses_int_01 tank_gas_cage_01a
metal_table_01a shelf_metal_wire_01b shopping_basket_01c workbench_wood_01a sign_construction_03a gym_rack_power_01a
statue_classical_01a crate_wood_08a shelf_metal_11b sign_nb_lel_02_parkingzone_02a cart_mail_02a bench_wood_02a
light_floor_lamp_01a chair_plastic_07a dumpster_plastic_01c cereal_box_row_01b chair_metal_09a weight_platetree_01b
lounger_shade_01b tileadhesive_bag_01b veg_pot_nursery_bag_lrg_03 bin_07b monitor_medical_02a shelf_unit_01a
display_magazine_01a weight_bench_02a tank_gas_07a cart_metal_02a cabinet_filing_01b veg_pot_bougainvillea_sml_01
rob_vault_practice_01c table_wicker_01a table_05c box_cardboard_firework_empty_01a veg_pot_flwr_arrng_med_03
water_fountain_04a locker_tr_sby_01a flightcase_01b rub_tyre_mx_pile_01a barrel_plastic_01a artisan_display_15b
shelf_plastic_02a barrier_metal_01a target_comp_05a baits_01a rack_clothes_01a veg_crop_potato_med_01_single
trafficbarricade_02b int_storage_shelf_01c homeless_tent_01a lsd_apparatus_05a tool_impactbox_01a parking_valet_03d
mag_rack_01a rack_wood_snake_03a chair_hair_01a chair_office_sn42_01a cabinet_display_01a utilitypole_floodlight_01b
veg_pot_snakeplant_int_02 menu_stand_10a sofa_ratan_01a_1s garden_ornament_bird_04a lounger_08c con_crate_01a
bench_garden_02b drawers_unit_02b pallet_tyres_01b target_wildwest_01a stall_fruit_03h roadcone_light_01a
veg_tree_palm_support_med_03 light_table_urn_08a tool_generator_01a parking_meter_03a table_side_11a
sign_election_krever_b_01a sign_wyattmotors_01a juice_bottle_row_02a veg_pot_bromeliad_int_02 pot_roman_08a
light_floor_task_02a light_table_task_01a pallet_box_17a table_barrel_02a desk_cheap_01a dumpster_scrap_01b
target_griffin_04a locker_02b conv_shelf_ind_01c pedcrossing_02a fan_stand_01a folder_stack_05a
box_cardboard_bighouse_stack_02a basketball_hoop_01e veg_pot_fern_lrg_03 counter_retail_18d
garden_ornament_flamingo_01a display_bank_02a speaker_stage_01b pallet_beer_01a printer_01a pallet_tub_01a
tyre_new_01c shelf_com_05b veg_pot_yucca_int_02 microwave_01b bridge_control_03a display_food_01a
kitchen_cupboard_ky35_01a veg_pot_plantmix_sml_01 com_shelving_01a veg_pot_bouquet_int_10 barrier_concrete_03b
fridge_half_01b veg_hedge_l_corner_03 jewel_counter_w_08e wheelbarrow_02a bucket_04a barrel_gang_kolt_02b
clutter_storage_01a table_coffee_24a compressor_02a veg_pot_fern_med_03 haybale_02a equipment_para_box_02a
painting_easel_01a chair_metalpatio_01a shelf_autoproducts_02a bathroom_shelving_01a clutter_boxes_07a
laundrybasket_03a extinguisher_03a rub_fire_damaged_chair_02a rubbish_motel_table_01 gasmeter_01b vase_18d
clutter_workshop_06a target_zombie_07a display_dvd_02a luggage_02b vending_fridge_01b utensils_01a
clutter_commercial_02b veg_pot_dead_med_01 gaspump_vintage_01a veg_pot_birdsofpara_int_01 patio_heater_02a
table_modern_02d wood_planks_02a table_garden_06a bin_fastfood_02a pathlight_12a phonebox_03c veg_pot_banana_int_02
rub_sofa_02a pallet_pile_02a chair_wood_21a lobster_boxes_02b barrel_biohazard_02a farm_pallet_stackedpots_01a
farm_trough_01a sandbag_01c dumpster_02a veg_pot_plantmix_med_03 outboard_motor_02a cart_shopping_01a fan_03a
barrier_rope_01a truck_sack_01b gumball_01a pc_tower_05a shelf_book_02a rub_shelves_01a table_metal_03a bin_int_04a
trafficdrum_01a rub_tyre_pile_05c ship_keelblock_01b fencetech_rail_09_0m5 cabinet_office_02a coolbox_raptorade_02a
veg_pot_flwr_arrng_sml_03 antenna_12a bar_fridge_03a skylight_01a barrel_pile_04a fishingnet_crate_01a sweet_disp_02a
grocery_chips_display_01a tv_06a veg_bush_bougainvillea_med_01 con_railings_04a binbag_04a veg_pot_orchid_int_01
veg_pot_birdofparadise_med_02 chair_wicker_07a veg_bush_rosemary_med_01 beachball_01b conv_crisps_rack_01a
chair_stool_17b shelf_supermarket_01a veg_crop_cornstlaks_med_03 leaflets_tourism_01b whiskey_stock_05a
sun_glass_stand_01b engine_hoist_01a veg_bush_broad_02 super_furia_seat_01a veg_bush_fern_sml_01
light_floor_torchiere_04b spirit_row_01a shelf_bamboo_01a cooker_01a mannequin_04a partition_office_02a
tyre_racing_01a barrel_brooks_01c box_cardboard_bighouse_03a shredder_01a coatrack_01a fridge_03a bed_medical_01a
bbq_08a veg_pot_sago_palm_med_01 curtain_int101_mot1_01a washing_machine_01a drinks_dispenser_04a roadcone_01c
statue_deepeyes_01b racing_marker_09a golf_bag_02a worklight_01c thrift_shelving_03a display_tobacco_01c bench_15a
cement_bags_01a barrier_warning_board_01b chair_leather_02a veg_pot_bouquet_med_04 tool_rake_02a glassstillage_01a
barrel_exp_01a sign_road_rooster_01a chair_arm_03a wine_displayrack_02a crate_mail_gopostal_01b airport_trolley_01a
trolley_porter_02a beach_storage_01a wine_row_01c soda_pack_04a rub_cardboard_flat_06a chair_barber_01a
breezeblock_02b table_ornate_01a veg_pot_croton_int_02 coffee_filter_01a box_cardboard_15a trolley_flatbed_02c
bar_display_spirits_01b tool_drawer_01b arcade_game_03a bowling_pin_box_01a wood_partition_01b paper_bag_02a
rum_stock_02a tool_vacuum_01a aircon_m_01a light_airport_taxiway_01b pallet_medwaste_01b bollard_drivein_01a
electricbox_26a terrarium_01a rub_fridge_01a tool_topchest_01a car_jack_02a scrap_truck_engine_01a
counter_food_hot_02b veg_pot_floral_lrg_02 monitor_lcd_01d chair_office_07a light_table_box_01a streetlight_18a
pallet_stack_01c parasol_08a screen_privacy_01b clothes_bag_01b gaspump_01a conv_fridge_01d chair_waiting_03a
pallet_rooftiles_01a vodka_stock_03a tool_mitresaw_01a toolbox_04a sign_wetfloor_01a sign_carwash_01c paint_tub_01b
table_wood_06a table_console_10a construction_bag_02a freezer_unit_02a trolley_luggage_01a liquor_stock_combo_03a
box_cardboard_flat_02a petfood_furries_02a menu_stand_generic_02a veg_coral_pipesponge_01_ps guitar_amp_01a
food_condiments_01a wine_stock_03b sign_tw10_09_letter_m tikiman_02a shelf_wood_modular_01a gnome_01a
storage_shelf_03b beer_disp_pallet_02a pallet_bag_01a lime_bags_01d beer_stock_01a firepit_05a veg_pot_dead_sml_01
garden_flower_01a cement_blocks_01b drum_kit_01b veg_pot_areca_palm_med_02 chair_ornate_01b barrier_plastic_01a
feedbag_01d speaker_07a trolley_cage_01e aircon_s_13a runway_sign_06m groundpipe_02a clutter_filing_01b
trolley_painting_01a veg_pot_plantmix_lrg_01 target_criminal_01a drawer_ky44_01b chair_camping_01a
veg_pot_leafy_med_02 light_table_club_shade_02a server_07a tool_sawhorse_02a scrap_car_bumper_01a
microphone_stand_01a veg_bush_flax_orange_med_01 sign_evergreenmalldirection_01a tank_reptile_01a art_sculpture_01a
ps_cabinet_display_01b equipment_diving_01a roof_pipe_03a shoe_box_1_2m_01a display_jeweller_01h paperroll_01a
table_plastic_03c chair_modern_06a barbell_03a tub_stackable_01a garden_hose_03a table_picnic_01a
veg_tree_beech_sap_01 chiller_retail_02b piano_keyboard_02a veg_tree_baldcypress_sap_02 pc_01b desk_office_02b
table_dining_03b chair_tattoo_02a shelf_com_w_06a stepladder_08a atm_05a fencetech_wood_10_0m5 vending_soda_02a
veg_pot_bucket_flwr_01 veg_bush_topiary_med_02 sign_election_henshaw_b_01a airwater_01a shelf_end_stand_03b
coffee_machine_01a bench_int_03a jewel_desk_w_01a]]
local ROAD_CARS = {
    "xls", "reclaimer", "yosemite", "landstalker2", "stallion", "tulip", "paragon", "rancher", "hustler",
    "dominator9", "bison900", "ruiner", "rebel", "vstr", "parkland", "sungrazer", "bfinjection4", "growler", "chino",
    "primo", "banshee", "riata", "tailgater2", "dominator7", "lasso", "vitello", "coquette", "dominatorbuggy",
    "impaler6", "zion2", "yosemite1500", "comet7", "stanier55", "bogan", "jugular", "reclaimerclassic", "baller2",
    "cheetah2", "deviant", "ganado", "vectre", "thrax", "willard", "elegy", "blista2", "penumbra", "raiden",
    "bandito",
}
do -- loading: a road that is laid ahead of the camera and taken away behind it, at the same metre in every run
    local S = layout({ y = -6.0, up = 2.6, sway = 2.0, push = 0.0, look = { 0.0, 0.0, 0.0 }, fov = 55.0 })
    STAGES.drive = S
    S.props = {}
    -- 90 km/h; cars are held where they were put until `drop` m away, as the floor far off may not carry them yet
    S.road = { cols = 12, speed = 25.0, ahead = 370.0, behind = 15.0, drop = 150.0, common = 220, new = 13 }
    S.blast_every_s, S.n_blasts = 0.75, 50
end
-- One row of the road, 12.22 m long: the floor, a wall on either side (instead of the floor there) with things and a
-- tree on top, a parked car at each wall, and 28 things and plants beside the lane; `new` of the things are there for the
-- first time. About 50 pieces: the game crashes when 1850 stand (2026-12-31), and 34 rows do.
local function road_row(r: number, things: { string }, cars: { string })
    local C, B, half = STAGES.drive.road, DECK.box, STAGES.drive.road.cols / 2
    local row, y, n = {}, (r + 0.5) * B.l, 0
    local function thing(x: number, dy: number, z: number, m: string?)
        n += 1
        local i = n * 5 % 32 < C.new and C.common + (r + 1) * C.new + n * 5 % 32 or (r * 19 + n * 7) % C.common
        table.insert(row, { m or things[i % #things + 1], x, y + dy, z, (n + r) % 4 * 90, "props" })
    end
    for col = 2, C.cols - 1 do
        table.insert(row, { DECK.boxes[(col * 3 + r * 5) % #DECK.boxes + 1], (col - half - 0.5) * B.w, y, -B.h, 0, "props" })
    end
    for side = -1, 1, 2 do
        local x, levels = side * (half - 0.5) * B.w, (r + side) % 3 == 0 and 3 or 2
        for level = 0, levels - 1 do
            table.insert(row, { DECK.boxes[(r * 3 + level * 2 + side + 1) % #DECK.boxes + 1], x, y, level * B.h, 0, "props" })
        end
        thing(x, -3.6, levels * B.h)
        thing(x, 0, levels * B.h, TREES[(r * 2 + (side + 1) // 2) % #TREES + 1])
        thing(x, 3.6, levels * B.h)
        for k = 0, 15 do
            if k // 4 < 3 or k % 4 > 1 then -- the car stands on the other two places at the wall
                thing(side * (3.9 + 2.65 * (k // 4)), -4.6 + 3.05 * (k % 4), 0, k < 4 and k % 2 == 0 and PLANTS[(r * 4 + k + (side + 1) // 2) % #PLANTS + 1] or nil)
            end
        end
        table.insert(row, { cars[(r * 2 + (side + 1) // 2) % #cars + 1], side * 11.85, y - 3.0, 0.6, (r + side) % 3 == 0 and 180 or 0, "cars" })
    end
    return row
end
do -- explosions: wrecks, blasts and gunfire between parked cars; the people only watch, from the top of the side walls
    local S = layout({ y = -8.0, up = 6.5, sway = 6.0, push = 4.0, look = { 0.0, 23.0, 1.0 }, fov = 50.0 })
    STAGES.action = S
    S.acts, S.rehearse_s, S.calm_s = CHEER, 14, 12
    local across, deep, y0, dy = { -11.6, -5.8, 0.0, 5.8, 11.6 }, 7, 9.0, 6.2
    local turns, n = { 10, 95, -20, 80, 170, -75, 35, 185 }, 35
    for i = 0, n - 1 do -- { x, y, heading }, headlights on; the models in turn
        table.insert(S.cars, { across[i % 5 + 1], y0 + dy * (i // 5), turns[(i * 3 + i // 5) % #turns + 1] })
    end
    -- blown up before anything is measured, one of each model, so every effect has been drawn once
    S.spare_cars = { { -11.6, 2.8, 90 }, { -5.8, 2.8, 80 }, { 0.0, 2.8, 95 }, { 5.8, 2.8, 100 }, { 11.6, 2.8, 90 } }
    -- the timetable, in seconds from the start: every 2 s the next car of `order` blows up, and every second a blast at
    -- the next of `blasts`, over and over; a wreck's fire is put out after `burn_s`, so the same number burns at any
    -- second of any run. The game shows 16 explosions at once at most.
    for k = 0, 17 do
        table.insert(S.order, (17 + k * 13) % n + 1) -- scattered, and never the same one twice
    end
    S.n_blasts = 36
    S.blasts = { { -9, 12, 0.6 }, { 3, 25, 0.6 }, { 9, 37, 0.6 }, { -3, 18, 0.6 }, { -14, 55, 6.0 }, { 9, 18, 0.6 }, { -9, 31, 0.6 }, { 3, 12, 0.6 },
                 { -3, 43, 0.6 }, { 9, 25, 0.6 }, { 13, 55, 6.0 }, { -3, 31, 0.6 } }
    S.shots_per_s = 20
    S.guns = { { -14.5, 47.0, 1.5 }, { 14.5, 46.0, 1.5 }, { 0.0, 47.5, 1.5 }, { -15.0, 8.0, 1.5 } }
    S.marks = { { -5, 11, 0.5 }, { 13.8, 17, 1.0 }, { 3.5, 10, 0.5 }, { 15.8, 33, 1.5 }, { 7.5, 17.5, 0.5 }, { -15.8, 30, 1.5 }, { 0.5, 22.5, 0.5 } }
    -- { model, radius of its circle, height, seconds a lap, where on the circle it starts (degrees) }
    S.helis = { { "maverick", 24.0, 17.0, 20.0, 0 }, { "buzzard", 31.0, 24.0, 27.0, 200 }, { "swift", 27.0, 21.0, 23.0, 110 }, { "buzzard", 20.0, 28.0, 16.0, 300 } }
    local gaps = { "works", "rubbish", "boxes", "cafe", "drinks" }
    for i = 0, 23 do -- between any four cars
        put_kit(S, gaps[i * 3 % #gaps + 1], -8.7 + 5.8 * (i % 4), y0 + dy * (i // 4 + 0.5), (i * 50) % 360)
    end
    for i = 0, 13 do -- along both walls
        for side = -1, 1, 2 do
            put(S, CRATES[(i + side + 1) % #CRATES + 1], side * 14.9, 6.0 + i * 3.0, 0, i % 4 * 90)
            put(S, SINGLES[(i * 3 + side + 1) % #SINGLES + 1], side * 15.1, 7.5 + i * 3.0, 0, (i * 61) % 360)
            put(S, LITTER[(i * 5 + side + 1) % #LITTER + 1], side * 13.7, 7.5 + i * 3.0, 0, (i * 83) % 360)
        end
    end
    for i = 0, 10 do -- on top of them
        for side = -1, 1, 2 do
            put(S, CRATES[(i + 5 * side + 5) % #CRATES + 1], side * 17.7, 15.0 + i * 3.0, 2 * DECK.box.h, i % 4 * 90)
            table.insert(S.peds, { side * 16.7, 16.5 + i * 3.0, side * 90, 2 * DECK.box.h })
        end
    end
    for i = 0, 11 do -- plants at the edge of the walls behind them, trees at every other place
        for side = -1, 1, 2 do
            put(S, i % 2 == 0 and TREES[(i * 5 + side + 1) % #TREES + 1] or PLANTS[(i * 7 + side + 1) % #PLANTS + 1], side * 18.0, 13.5 + i * 3.0, 2 * DECK.box.h, i * 77 % 360)
        end
    end
    for i = 0, 3 do -- { smoke, burst pipes, gas flames }: away from the people, and few enough for the 16 explosions at once
        local side = i % 2 == 0 and -1 or 1
        fx(S, ({ "water", "plume", "water", "plume" })[i + 1], side * 14.6, 12.0 + 11.0 * i, 0.4, 9.0, 0.5 + i)
        fx(S, "flame", side * 8.7, 12.1 + 6.2 * i, 0.5, 7.0, 1.0 + i)
    end
    fx(S, "smoke", -6.0, 50.0, 0.4, 12.0, 0.8)
    fx(S, "smoke", 6.0, 50.0, 0.4, 12.0, 6.8)
end
do -- people: 108 of them dance in front of a stage, with food and seats all around
    local S = layout({ y = -4.0, up = 3.6, sway = 5.0, push = 3.0, look = { 0.0, 18.0, 1.0 }, fov = 50.0 })
    STAGES.crowd = S
    for i = 0, 107 do
        local c, r = i % 12, i // 12
        table.insert(S.peds, { -9.9 + 1.8 * c + 0.35 * math.sin(i * 2.4), 5.0 + 2.0 * r + 0.35 * math.cos(i * 3.7), (i % 3 == 0 and 180 or 0) + 40 * math.sin(i * 1.7) })
    end
    local around = { "cafe", "drinks", "snack", "lounge", "rubbish" }
    for i = 0, 12 do
        for side = -1, 1, 2 do
            put_kit(S, around[(i * 2 + side + 1) % #around + 1], side * 13.9, 5.0 + i * 3.0, side * 90 + 12 * math.sin(i))
            put(S, SINGLES[(i * 3 + side + 1) % #SINGLES + 1], side * 15.3, 6.5 + i * 3.0, 0, (i * 61) % 360)
        end
    end
    local shade = { "prop_am_parasol_01a", "prop_am_parasol_04a", "prop_am_parasol_07a" }
    for i = 0, 11 do -- tables in the shade behind the crowd
        local x, y = -9.0 + 6.0 * (i % 4), 26.0 + 4.8 * (i // 4)
        put(S, shade[i % 3 + 1], x + 1.3, y + 0.9, 0, 0)
        put_kit(S, i % 2 == 0 and "cafe" or "snack", x, y, (i * 40) % 360)
        put(S, LITTER[i % #LITTER + 1], x - 2.2, y + 1.5, 0, (i * 83) % 360)
    end
    put(S, "prop_am_dj_desk_01a", 0, 45.0, 0, 0)
    for i = -3, 3 do
        if i ~= 0 then
            put_kit(S, "music", i * 3.4, 46.2, 0)
        end
    end
    for i = 0, 11 do -- a green edge around the crowd, trees on the walls
        for side = -1, 1, 2 do
            put(S, PLANTS[(i * 2 + (side + 1) // 2) % #PLANTS + 1], side * 11.9, 3.6 + i * 3.6, 0, i * 77 % 360)
            put(S, TREES[(i * 2 + (side + 1) // 2) % #TREES + 1], side * 17.4, 5.0 + i * 4.6, 2 * DECK.box.h, i * 131 % 360)
        end
    end
    for i = 0, 3 do -- the show at the stage and on the walls
        fx(S, ({ "plume", "sparks", "sparks", "plume" })[i + 1], -9.0 + 6.0 * i, 48.0, 0.4, 6.0, 0.5 + 0.75 * i)
        fx(S, "water", (i % 2 == 0 and -1 or 1) * 16.6, 14.0 + 9.0 * i, 2 * DECK.box.h + 0.2, 9.0, 1.0 + i)
    end
    fx(S, "firework", -12.0, 50.0, 9.0, 3.0, 1.5)
    fx(S, "firework", 12.0, 50.0, 9.0, 3.0, 3.0)
    S.helis = { { "maverick", 30.0, 22.0, 30.0, 40 } }
end
do -- light: a show at night between glass, mirrors, polished cars, neon signs and moving coloured lights
    local S = layout({ y = -5.0, up = 2.4, sway = 5.0, push = 4.0, look = { 0.0, 19.0, 1.4 }, fov = 50.0 })
    STAGES.lights = S
    for i = 0, 14 do
        table.insert(S.cars, { -10.4 + 5.2 * (i % 5), 9.0 + 11.0 * (i // 5), ({ 30, -25, 205, 20, -30 })[i % 5 + 1] + 60 * (i // 5) })
    end
    local shop = { "jewels", "bar", "cabinet", "lamps" }
    for i = 0, 9 do -- two rows between the cars, facing the camera
        put_kit(S, shop[(i + i // 5) % #shop + 1], -10.4 + 5.2 * (i % 5), 14.5 + 11.0 * (i // 5), 0)
    end
    for i = 0, 11 do -- both sides, facing the middle
        for side = -1, 1, 2 do
            put_kit(S, shop[(i + side + 1) % #shop + 1], side * 14.6, 6.0 + 3.4 * i, side * -90)
        end
    end
    local neon = { "bar_01a", "cocktail_01a", "coffee_01a", "patriotbeer_01a", "gun_01a", "pride_01a", "logger_01a", "fish_01a", "blarneys_01a", "pool_01a" }
    for i = 0, 27 do -- the signs' backs are flat: on the walls' containers
        local m = "prop_am_sign_neon_" .. neon[i * 3 % #neon + 1]
        put(S, m, -15.95, 14.0 + 1.25 * i, 2.7 + 1.3 * (i % 2), 90)
        put(S, m, 15.95, 14.0 + 1.25 * i, 2.7 + 1.3 * (i % 2), -90)
    end
    for i = 0, 11 do
        put(S, "prop_am_sign_neon_" .. neon[i * 7 % #neon + 1], -13.2 + 2.4 * i, 48.87, 2.4 + 1.6 * (i % 2), 0)
    end
    for i, m in { "prop_am_statue_ball_01a", "prop_am_statue_cube_01a", "prop_am_statue_cylinder_01a", "prop_am_statue_horse_01a", "prop_am_garden_fountain_01a" } do
        put(S, m, -15.6 + 5.2 * i, 41.0, 0, 0)
    end
    for i = 0, 7 do -- { x, y } of lamp posts and palms
        local side = i % 2 == 0 and -1 or 1
        put(S, "prop_am_streetlight_05b", side * 12.6, 5.0 + 10.5 * (i // 2), 0.05, 90)
        put(S, "veg_pot_areca_palm_sml_01", side * 12.9, 13.3 + 11.0 * (i // 2), 0, i * 45)
    end
    local colours = { { 255, 40, 90 }, { 40, 120, 255 }, { 60, 255, 120 }, { 255, 170, 40 }, { 190, 60, 255 }, { 60, 240, 255 } }
    for i = 0, 23 do -- { x, y, z, red, green, blue, radius of its circle, seconds a lap (backwards if below 0) }
        local c = colours[i % #colours + 1]
        table.insert(S.lights, { -9.0 + 6.0 * (i % 4), 6.0 + 6.5 * (i // 4), 2.2 + 0.4 * (i % 3), c[1], c[2], c[3], 2.0, (i % 2 == 0 and 1 or -1) * (7.0 + i % 5) })
    end
    for i = 0, 7 do -- floodlights: on the first cars and on the statues, warm and cold in turn
        local c = i % 2 == 0 and { 255, 214, 170 } or { 190, 215, 255 }
        table.insert(S.lights, { -10.4 + 6.9 * (i % 4), i < 4 and 5.0 or 38.5, 4.6, c[1], c[2], c[3], 0.0, 10.0, 0.0, 12.0, 40.0 })
    end
    for i = 0, 11 do -- blinking lights along the tops of the walls
        local side = i % 2 == 0 and -1 or 1
        local c = i % 3 == 0 and { 255, 60, 30 } or i % 3 == 1 and { 40, 90, 255 } or { 255, 190, 40 }
        table.insert(S.lights, { side * 14.8, 6.0 + 6.6 * (i // 2), 6.4, c[1], c[2], c[3], 0.0, 10.0, 0.8 + 0.1 * (i % 4), 9.0, 45.0 })
    end
    for i = 0, 9 do
        for side = -1, 1, 2 do
            put(S, TREES[(i * 3 + side + 8) % #TREES + 1], side * 17.4, 6.0 + i * 5.0, 2 * DECK.box.h, i * 131 % 360)
        end
        put(S, PLANTS[(i * 7 + 3) % #PLANTS + 1], -11.7 + 2.6 * i, 36.9, 0, i * 77 % 360)
    end
    for i = 0, 3 do -- smoke and water for the light to catch, flames and fireworks of their own
        fx(S, ({ "water", "plume", "plume", "water" })[i + 1], -11.4 + 7.6 * i, 44.6, 0.3, 9.0, 0.5 + i)
        fx(S, ({ "violet", "flame", "violet", "flame" })[i + 1], (i % 2 == 0 and -1 or 1) * 12.6, 10.0 + 10.5 * (i // 2), 0.4, 6.0, 1.0 + i)
    end
    fx(S, "firework", -9.0, 52.0, 9.5, 3.0, 1.5)
    fx(S, "firework", 9.0, 52.0, 9.5, 3.0, 3.0)
    fx(S, "sparks", 0.0, 52.0, 8.6, 6.0, 2.0)
    S.helis = { { "buzzard", 26.0, 20.0, 24.0, 120 } }
end

-- The scenes of one set; SCENES is the list the current run plays (and the checklist shows).
-- Sets:
--   quick      the busy street only: about 2 min a run
--   medium     the scenes with `short`, as their phases there: about 5 min
--   long       every scene: the benchmark (and the PortWatch run)
-- The long set is the reference: the smaller ones leave scenes and phases out, and play the rest the same way.
-- Old names: short = medium, report = quick.
--   synthetic  the four scenes built at sea, about 9 min (a scene with `set` is in that one only)
local SETS = { quick = true, medium = true, long = true, synthetic = true }
local SET_ALIAS = { short = "medium", report = "quick" }
local function scene_set(set: string)
    local out = {}
    for _, sc in SCENES_ALL do
        local c = nil
        if sc.set or set == "action" then
            if sc.set == set then
                c = table.clone(sc)
            end
        elseif set == "quick" then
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
    action = "by timetable",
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

-- Where the camera of layout S is and looks after `s` of `len` seconds, for a stage at (x, y) with its deck at z.
local function stage_view(S, x: number, y: number, z: number, s: number, len: number)
    local C = S.cam
    if S.road then -- straight on, swaying a little from side to side
        return { cam = { x + C.sway * math.sin(s * 0.6), y + C.y + S.road.speed * s, z + C.up }, fov = C.fov, rot = { -0.03, 0.0, 0.0 } }
    end
    local k = math.clamp(s / len, 0, 1)
    local cx, cy, cz = C.sway * math.sin(2 * math.pi * k), C.y + C.push * math.sin(math.pi * k), C.up
    local dx, dy, dz = C.look[1] - cx, C.look[2] - cy, C.look[3] - cz
    return { cam = { x + cx, y + cy, z + cz }, fov = C.fov,
             rot = { math.atan2(dz, math.sqrt(dx * dx + dy * dy)), 0.0, math.atan2(-dx, dy) } }
end
-- The spot for a stage there: the (hidden) character stands behind the camera.
local function stage_spot(S, x: number, y: number, z: number)
    return { x = x, y = y - 14.0, z = z + 1.0, cam = "view", interior = 0, view = stage_view(S, x, y, z, 0, 1) }
end

local function spot_of(name: string)
    if name == "sea" then -- not a saved one; its place and height are found out before anything is built
        local s = CFG.stage.spots[1]
        return stage_spot(STAGES.action, s[1], s[2], DECK.box.h - CFG.stage.sink)
    end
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

local crowd = "populated" -- populated | empty | action (nobody but what the script places) | drive | walk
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
    if crowd == "empty" or crowd == "action" then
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
    N("ENTITY::SET_ENTITY_COORDS", "h,v3,b,b,b,b,f32->", h, 60.0 * ((slot or 0) % 100), 60.0 * ((slot or 0) // 100 % 100), -500.0, false, false, false, false, 0.0)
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
    if mode == "empty" or mode == "action" then
        if mode == "empty" then
            block_spawns(true, tag) -- would refuse the action scene's own pieces too
        end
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
        if crowd == "empty" or crowd == "action" then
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

-- The stage while it stands: its layout, every placed entity by its handle, and how far the timetable has got.
-- mode: "off", "rehearse" (the camera, the helicopters, one of each effect) or "play".
local stage = { plan = STAGES.action, mode = "off", t0 = 0.0, len = 1.0, x = 0.0, y = 0.0, z = 0.0, props = {} :: { string }, cars = {} :: { string }, spare = {} :: { string },
                peds = {} :: { string }, helis = {} :: { string }, up = false, booms = 0, blasts = 0, shots = 0, out = 0, cars_hit = 0, late = 0.0, fx = {} :: { number },
                waiting = {} :: { [number]: any }, road = nil :: any }
local orphans: { [number]: number } = {} -- requests given up, by when: what still comes goes to `trash`
local trash: { string } = {} -- placed entities to take away, a few each tick
local NOBODY = string.rep("\0", 16)

-- The timetable from its start.
local function stage_start(mode: string, len: number)
    stage.mode, stage.t0, stage.len, stage.fx = mode, now_s(), len, {}
    stage.booms, stage.blasts, stage.shots, stage.out, stage.cars_hit, stage.late = 0, 0, 0, 0, 0, 0.0
end

-- Asks the game for a piece; the request's number, or nil when it won't.
local function stage_ask(kind: string, p): number?
    local x, y, z, m = stage.x + p[2], stage.y + p[3], stage.z + p[4], vise.mm3_64(p[1])
    local ok, id
    if kind == "props" then
        ok, id = N("VISE::_CREATE_OBJECT_TRACKED", "u64,v3,b->u32", m, x, y, z, false)
    else
        ok, id = N(kind == "peds" and "VISE::_CREATE_PED_TRACKED" or "VISE::_CREATE_VEHICLE_TRACKED", "u64,v3,f32->u32", m, x, y, z, math.rad(p[5]))
    end
    return ok and type(id) == "number" and id ~= 0 and id or nil
end

-- How far a car or person is from its place at (x, y), nil when it is gone.
local function stage_off(h: string, x: number, y: number): number?
    local ok, hx, hy = N("ENTITY::GET_ENTITY_COORDS", "h,b->v3", h, true)
    return ok and hx and math.sqrt((hx - stage.x - x) ^ 2 + (hy - stage.y - y) ^ 2) or nil
end

local function move_player(x: number, y: number, z: number)
    local ped = player_ped()
    if ped then
        N("ENTITY::SET_ENTITY_COORDS", "h,v3,b,b,b,b,f32->", ped, x, y, z, false, false, false, false, 0.0)
    end
end

local function stage_boom(p: { number }, kind: number, scale: number, shake: number)
    N("FIRE::ADD_EXPLOSION", "v3,i32,f32,b,b,f32->", stage.x + p[1], stage.y + p[2], stage.z + p[3], kind, scale, true, false, shake)
end
local function stage_blast(p: { number })
    stage_boom(p, DECK.blast, DECK.scale, 0.3)
end

local function stage_wreck(car: string?, at: { number }): boolean
    if not car or not vise.native.handle_valid(car) then
        return false
    end
    local ok, there = N("ENTITY::DOES_ENTITY_EXIST", "h->b", car)
    if not (ok and there) then
        return false
    end
    N("ENTITY::SET_ENTITY_INVINCIBLE", "h,b->", car, false)
    N("VEHICLE::EXPLODE_VEHICLE", "h,b,b,h->", car, true, false, NOBODY)
    stage_blast({ at[1], at[2], 0.5 })
    return true
end

local function stage_shot(i: number)
    local S = stage.plan
    local a, b = S.guns[i % #S.guns + 1], S.marks[i % #S.marks + 1]
    -- damage, collision, weapon, whose, heard, speed, seen (the order the game reads them in)
    N("MISC::SHOOT_SINGLE_BULLET_BETWEEN_COORDS", "v3,v3,i32,b,u32,h,b,f32,b->",
        stage.x + a[1], stage.y + a[2], stage.z + a[3], stage.x + b[1], stage.y + b[2], stage.z + b[3],
        0, true, vise.joaat(DECK.weapon), NOBODY, true, 800.0, false)
end

-- A piece is there: held still, at the very spot, and not to be broken before its time.
local function stage_settle(kind: string, h: string, p)
    local head = math.rad(p[5])
    if kind == "props" then
        N("ENTITY::SET_ENTITY_COORDS_NO_OFFSET", "h,v3,b,b,b,f32->", h, stage.x + p[2], stage.y + p[3], stage.z + p[4], false, false, false, 0.0)
        N("ENTITY::SET_ENTITY_HEADING", "h,f32->", h, head)
    end
    if kind == "props" or kind == "helis" then
        N("ENTITY::FREEZE_ENTITY_POSITION", "h,b->", h, true)
    end
    N("ENTITY::SET_ENTITY_VISIBLE", "h,b->", h, true)
    if kind ~= "props" or #stage.plan.order > 0 then -- the game crashes at about 850 of them (2026-12-31): only what explosions could break
        N("ENTITY::SET_ENTITY_INVINCIBLE", "h,b->", h, true)
    end
    N("ENTITY::SET_ENTITY_LOD_DIST", "h,i32->", h, CFG.stage.lod_m)
    if kind == "props" then
        -- the game crashes when scripts hold about 400 entities (2026-12-31): one that stands still is handed over to
        -- it. The handle stays good, and delete_entity takes it back first.
        local hb = buffer.create(16)
        buffer.writestring(hb, 0, h)
        N("ENTITY::SET_ENTITY_AS_NO_LONGER_NEEDED", "buf->", hb)
    elseif kind == "helis" then
        N("ENTITY::SET_ENTITY_COLLISION", "h,b,b->", h, false, false)
        N("VEHICLE::SET_VEHICLE_ENGINE_ON", "h,b,b,b->", h, true, true, false)
    elseif kind == "cars" then
        N("VEHICLE::SET_VEHICLE_ENGINE_ON", "h,b,b,b->", h, true, true, false)
        N("VEHICLE::SET_VEHICLE_LIGHTS", "h,i32->", h, 2) -- on
        N("ENTITY::SET_ENTITY_VELOCITY", "h,v3->", h, 0.0, 0.0, -0.5) -- asleep in the air until pushed (measured 2026-12-31)
    elseif kind == "peds" then
        N("PED::SET_BLOCKING_OF_NON_TEMPORARY_EVENTS", "h,b->", h, true)
        N("PED::SET_PED_CAN_RAGDOLL", "h,b->", h, false)
        -- for good, without the way into it
        N("TASK::TASK_START_SCENARIO_IN_PLACE_HASH", "h,u32,i32,b,u32,f32,b->", h, p[6], -1, false, 0, head, false)
    end
end

-- The road: asks for the rows that come within reach of `y`, in their order, and takes away those behind it.
local function road_tick(S, y: number)
    local R, C = stage.road, S.road
    if not R then
        return
    end
    while stage.mode ~= "drain" and R.row * DECK.box.l <= y + C.ahead do
        for _, p in road_row(R.row, R.things, R.cars) do
            table.insert(R.queue, { p = p, t = now_s() })
        end
        R.row += 1
    end
    for id, w in stage.waiting do
        local ok, state, h = N("VISE::_CREATE_RESULT", "u32->i32,h", id)
        if ok and state == 1 and now_s() - w.t < CFG.stage.piece_s then
            continue
        elseif ok and state == 2 and vise.native.handle_valid(h) then
            stage_settle(w.p[6], h, w.p)
            table.insert(R.live, { h, w.p[3] })
            if w.p[6] == "cars" then
                N("ENTITY::FREEZE_ENTITY_POSITION", "h,b->", h, true)
                table.insert(R.held, { h, w.p[3] })
            end
            local ms = (now_s() - w.t) * 1000
            R.came, R.sum_ms, R.max_ms = R.came + 1, R.sum_ms + ms, math.max(R.max_ms, ms)
            if w.p[3] < y + C.ahead / 3 then
                R.late += 1 -- near enough to be seen appearing
            end
        elseif not w.again then
            w.again = true
            table.insert(R.queue, R.next, w)
        else
            R.lost += 1
        end
        N("VISE::_CREATE_RELEASE", "u32->b", id)
        stage.waiting[id] = nil
        R.n_wait -= 1
    end
    while R.held[R.first_held] and R.held[R.first_held][2] < y + C.drop do
        N("ENTITY::FREEZE_ENTITY_POSITION", "h,b->", R.held[R.first_held][1], false)
        N("ENTITY::SET_ENTITY_VELOCITY", "h,v3->", R.held[R.first_held][1], 0.0, 0.0, -0.5)
        R.held[R.first_held] = false
        R.first_held += 1
    end
    for _ = 1, 8 do
        local w = R.queue[R.next]
        if not w or R.n_wait >= 48 then
            break
        end
        local id = stage_ask(w.p[6], w.p)
        if id then
            stage.waiting[id] = w
            R.n_wait += 1
        elseif not w.again then
            w.again = true
            break -- once more in the next frame
        else
            R.lost += 1
        end
        R.queue[R.next] = false
        R.next += 1
    end
    while R.live[R.first] and R.live[R.first][2] < y - C.behind do
        table.insert(trash, R.live[R.first][1])
        R.live[R.first] = false
        R.first += 1
    end
    if stage.mode ~= "drain" then -- the game deletes handed-over things more than 300 m from the (hidden) character
        move_player(stage.x, stage.y + y + (C.ahead - C.behind) / 2, stage.z + 1.0)
    end
end

local function stage_tick()
    for _ = 1, math.min(#trash, 3 + #trash // 50) do
        away_slot += 1
        remove_extra(table.remove(trash) :: string, away_slot)
    end
    for id, t0 in orphans do
        local ok, state, h = N("VISE::_CREATE_RESULT", "u32->i32,h", id)
        if ok and state == 2 and vise.native.handle_valid(h) then
            table.insert(trash, h)
        end
        if not ok or state ~= 1 or now_s() - t0 > CFG.stage.piece_s then
            N("VISE::_CREATE_RELEASE", "u32->b", id)
            orphans[id] = nil
        end
    end
    if stage.mode == "off" then
        return
    end
    local S, t = stage.plan, now_s() - stage.t0
    -- the camera and the helicopters: where the clock says, whatever the frame rate
    local s = S.road and (stage.mode == "play" and t or stage.mode == "drain" and stage.len or 0) or t
    if S.road then
        road_tick(S, S.cam.y + S.road.speed * s)
    end
    if cam >= 0 then
        local v = stage_view(S, stage.x, stage.y, stage.z, s, stage.len)
        N("CAMERA::SET_CAM_COORD", "i32,v3,b->", cam, v.cam[1], v.cam[2], v.cam[3], false)
        N("CAMERA::SET_CAM_ROT", "i32,v3,i32,b->", cam, v.rot[1], v.rot[2], v.rot[3], 2, false)
    end
    for i, h in stage.helis do
        local d = S.helis[i]
        local a = math.rad(d[5]) + 2 * math.pi * t / d[4]
        N("ENTITY::SET_ENTITY_COORDS_NO_OFFSET", "h,v3,b,b,b,f32->", h, stage.x + S.heli_mid[1] + d[2] * math.cos(a),
            stage.y + S.heli_mid[2] + d[2] * math.sin(a), stage.z + d[3], false, false, false, 0.0)
        N("ENTITY::SET_ENTITY_HEADING", "h,f32->", h, a % (2 * math.pi)) -- along the circle
        N("VEHICLE::SET_HELI_BLADES_FULL_SPEED", "h->", h)
    end
    for i, l in S.lights do -- each drawn anew every frame, on a circle of its own; { ..., seconds a blink, reach, strength }
        if l[9] and l[9] > 0 and (t + i * 0.23) % l[9] > l[9] / 2 then
            continue
        end
        local a = 2 * math.pi * (t / l[8] + i * 0.37)
        N("GRAPHICS::DRAW_LIGHT_WITH_RANGE", "v3,i32,i32,i32,f32,f32->", stage.x + l[1] + l[7] * math.cos(a), stage.y + l[2] + l[7] * math.sin(a),
            stage.z + l[3], l[4], l[5], l[6], l[10] or DECK.light_m, l[11] or DECK.light_power)
    end
    for i, e in stage.mode ~= "drain" and S.fx or {} do
        local n = stage.fx[i] or 0
        if t >= e[6] + n * e[5] then
            stage.fx[i] = n + 1
            stage_boom(e, e[4], 1.0, 0.0)
        end
    end
    while stage.shots < math.floor(t * S.shots_per_s) do
        stage.shots += 1
        stage_shot(stage.shots)
    end
    if stage.mode == "drain" then
        return
    elseif stage.mode == "rehearse" then
        while stage.booms < #stage.spare and t >= 1 + stage.booms * 1.5 do
            stage.booms += 1
            stage_wreck(stage.spare[stage.booms], S.spare_cars[stage.booms])
        end
        return
    end
    while stage.booms < #S.order and t >= S.first_s + stage.booms * S.every_s do
        stage.late = math.max(stage.late, t - (S.first_s + stage.booms * S.every_s))
        stage.booms += 1
        local i = S.order[stage.booms]
        if stage_wreck(stage.cars[i], S.cars[i]) then
            stage.cars_hit += 1
        end
    end
    while stage.blasts < S.n_blasts and t >= S.first_s + (stage.blasts + 0.5) * S.blast_every_s do
        stage.blasts += 1
        if S.road then -- beside the lane, 45 m ahead of where the camera is by the clock
            stage_blast({ stage.blasts % 2 * 13 - 6.5, S.road.speed * (S.first_s + (stage.blasts - 0.5) * S.blast_every_s) + 45, 0.6 })
        else
            stage_blast(S.blasts[(stage.blasts - 1) % #S.blasts + 1])
        end
    end
    while stage.out < stage.booms and t >= S.first_s + stage.out * S.every_s + S.burn_s do
        stage.out += 1
        local c = S.cars[S.order[stage.out]]
        N("FIRE::STOP_FIRE_IN_RANGE", "v3,f32->", stage.x + c[1], stage.y + c[2], stage.z, 5.0)
    end
end

-- Off with the stage: the pieces go to `trash`, the sea and the police back to normal.
local function stop_stage()
    stage.mode = "off"
    for id in stage.waiting do
        orphans[id] = now_s()
    end
    stage.waiting = {}
    if stage.road then
        for i = stage.road.first, #stage.road.live do
            table.insert(trash, stage.road.live[i][1])
        end
        stage.road = nil
    end
    if not stage.up then
        return
    end
    stage.up = false
    N("FIRE::STOP_FIRE_IN_RANGE", "v3,f32->", stage.x, stage.y + 30.0, stage.z, 80.0)
    for _, key in { "props", "cars", "spare", "peds", "helis" } do
        for _, h in stage[key] do -- (cars and people can have gaps when the scene was given up)
            table.insert(trash, h)
        end
        stage[key] = {}
    end
    N("WATER::_OVERRIDE_OCEAN_BEAUFORT_SCALE", "i32,b->", -1, false)
    local ok, pid = N("PLAYER::PLAYER_ID", "->i32")
    if ok and pid then
        N("PLAYER::SET_POLICE_IGNORE_PLAYER", "i32,b->", pid, false)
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
    stop_stage()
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

-- Frame times (ms) with their time, recorded every frame by the checklist's draw callback, or by the tick without one.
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

-- The groups the stage is built in: { what, kind, pieces }, a piece is { model, x, y, z, heading in degrees, what a person does }.
local function stage_groups(S, peds: { string })
    local floor, walls, props, cars, spare, people, helis = {}, {}, {}, {}, {}, {}, {}
    if S.road then
        return {}
    end
    local D, B = DECK, DECK.box
    local function box(list, c: number, r: number, level: number)
        table.insert(list, { D.boxes[(c * 3 + r * 5 + level * 2) % #D.boxes + 1], (c - (D.cols + 1) / 2) * B.w, (r - 0.5) * B.l, (level - 1) * B.h, 0 })
    end
    for r = 1, D.rows do
        for c = 1, D.cols do
            box(floor, c, r, 0)
            if r == D.rows then -- the wall at the back, higher in places
                box(walls, c, r, 1)
                box(walls, c, r, 2)
                if c % 5 < 2 then
                    box(walls, c, r, 3)
                end
            elseif r > 1 and (c == 1 or c == D.cols) then
                box(walls, c, r, 1)
                box(walls, c, r, 2)
            end
        end
    end
    for _, p in S.props do
        table.insert(props, p)
    end
    for i, c in S.cars do
        table.insert(cars, { D.car_models[(i - 1) % #D.car_models + 1], c[1], c[2], 0.6, c[3] })
    end
    for i, c in S.spare_cars do
        table.insert(spare, { D.car_models[(i - 1) % #D.car_models + 1], c[1], c[2], 0.6, c[3] })
    end
    for i, p in S.peds do
        local m = peds[(i * 7) % math.max(1, #peds) + 1] or ""
        local acts = m:sub(1, 4) == "a_f_" and S.acts.f or S.acts.m
        table.insert(people, { m, p[1], p[2], (p[4] or 0) + 1.0, p[3], acts[(i * 5) % #acts + 1] })
    end
    for _, h in S.helis do
        local a = math.rad(h[5])
        table.insert(helis, { h[1], S.heli_mid[1] + h[2] * math.cos(a), S.heli_mid[2] + h[2] * math.sin(a), h[3], h[5] })
    end
    return { { "floor", "props", floor }, { "walls", "props", walls }, { "props", "props", props }, { "cars", "cars", cars },
             { "spare cars", "spare", spare }, { "people", "peds", people }, { "helicopters", "helis", helis } }
end

-- A step that places one group, a few pieces at a time, each waited for by its request. The stage is only used
-- when every piece came: `give_up` ends the scene.
local function stage_place(tag: string, get, give_up: (string) -> ())
    local C = CFG.stage
    local list, next_i, tries, done, n_wait = nil :: any, 1, 0, 0, 0
    local again: { number } = {}
    return function(_)
        list = list or get()
        local what, kind, pieces = list[1], list[2], list[3]
        for id, w in stage.waiting do
            local ok, state, h = N("VISE::_CREATE_RESULT", "u32->i32,h", id)
            if ok and state == 2 and vise.native.handle_valid(h) then
                if kind == "props" then
                    table.insert(stage.props, h) -- three groups share this list
                else
                    stage[kind][w.i] = h -- by number: the timetable names them
                end
                stage_settle(kind, h, pieces[w.i])
                done += 1
            elseif not ok or state ~= 1 then -- refused or gone: once more
                w.failed = true
            elseif now_s() - w.t >= C.piece_s then
                give_up(string.format("%s: %s didn't come within %d s", what, pieces[w.i][1], C.piece_s))
                return true
            end
            if w.failed or state == 2 then
                N("VISE::_CREATE_RELEASE", "u32->b", id)
                stage.waiting[id] = nil
                n_wait -= 1
                if w.failed then
                    tries += 1
                    table.insert(again, w.i)
                end
            end
        end
        if tries > C.tries + #pieces // 10 then
            give_up(string.format("%s: the game refused %d pieces, last %s", what, tries, pieces[again[#again] or 1][1]))
            return true
        end
        for _ = 1, 2 do
            local i = table.remove(again)
            if not i and next_i <= #pieces then
                i = next_i
                next_i += 1
            end
            if not i then
                break
            elseif n_wait >= C.at_once then
                table.insert(again, i)
                break
            end
            local id = stage_ask(kind, pieces[i])
            if id then
                stage.waiting[id] = { i = i, t = now_s() }
                n_wait += 1
            else
                tries += 1
                table.insert(again, i)
            end
        end
        if done >= #pieces then
            log("stage: %d %s placed after %.1f s", done, what, now_s() - step_t0)
            return true
        elseif now_s() - step_t0 >= C.build_s then
            give_up(string.format("%s: %d of %d pieces after %d s", what, done, #pieces, C.build_s))
            return true
        end
        return false
    end
end

-- Steps of the action scene before the camera is placed: which of the spots is open sea, and how high its water is.
local function sea_steps(add, guarded, skip: () -> (), st, sc)
    local C = CFG.stage
    local i, t_try = 1, -1.0
    local deep = buffer.create(16)
    local function water(x: number, y: number): number?
        local ok, there = N("WATER::GET_WATER_HEIGHT_NO_WAVES", "v3,buf->b", x, y, 50.0, deep)
        return ok and there and buffer.readf32(deep, 0) or nil
    end
    add(guarded(function(_)
        local at = C.spots[i]
        if t_try < 0 then
            t_try = now_s()
        end
        local why = nil
        local nx, ny = road_node(at[1], at[2], 0.0)
        local road = nx and math.sqrt((nx - at[1]) ^ 2 + (ny - at[2]) ^ 2) or math.huge
        if road < C.road_m then
            why = string.format("a road %.0f m away", road)
        else
            local z = water(at[1], at[2])
            local around = { { -40, 0 }, { 40, 0 }, { -40, 80 }, { 40, 80 } }
            local S = STAGES[sc.stage]
            for d = 180, S.road and S.road.speed * sc.measure_s + S.road.ahead + 80 or 0, 100 do
                table.insert(around, { 0, d })
            end
            for _, c in around do
                local w = water(at[1] + c[1], at[2] + c[2])
                z = z and w and math.abs(w - z) < 0.5 and z or nil
            end
            if z then
                z = math.floor(z * 10 + 0.5) / 10
                stage.x, stage.y, stage.z = at[1], at[2], z - C.sink + DECK.box.h
                st.spot = stage_spot(STAGES[sc.stage], stage.x, stage.y, stage.z)
                st.at = { st.spot.x, st.spot.y, st.spot.z }
                move_player(st.at[1], st.at[2], st.at[3])
                setup[sc.id].spot, setup[sc.id].cam = st.at, st.spot.view.cam
                check(sc.id .. ".sea", true, string.format("place %d (%.0f, %.0f), water at %.1f m, deck at %.2f m, nearest road %s", i, at[1], at[2], z,
                    stage.z, road < math.huge and string.format("%.0f m away", road) or "unknown"))
                return true
            end
            if now_s() - t_try < C.spot_s then
                return false -- the water may still be loading
            end
            why = "no level water there"
        end
        log("%s: place %d (%.0f, %.0f) can't be used: %s", sc.id, i, at[1], at[2], why)
        i, t_try = i + 1, -1.0
        if i > #C.spots then
            check(sc.id .. ".sea", false, "none of the places is open sea")
            skip()
            return true
        end
        local s = stage_spot(STAGES[sc.stage], C.spots[i][1], C.spots[i][2], DECK.box.h - C.sink)
        move_player(s.x, s.y, s.z)
        N("STREAMING::LOAD_SCENE_START_SPHERE", "v3,f32,i32->b", s.x, s.y, s.z, CFG.load_radius, 0)
        return false
    end), "looking for open sea", 1)
end

-- Steps of the action phase: build the stage group by group (the frame time after each is logged: one of them once
-- slowed the whole game down), rehearse it, let it calm down; then the caller measures.
local function stage_steps(add, guarded, skip: () -> (), S, tag: string, name: string, length: number)
    local C = CFG.stage
    local groups = nil :: any
    local bare, last = 0.0, 0.0
    local function give_up(why: string)
        check(tag .. ".stage", false, why)
        skip()
    end
    add(guarded(once(function()
        stage.plan, stage.up = S, true
        N("WATER::_OVERRIDE_OCEAN_BEAUFORT_SCALE", "i32,b->", C.sea, true)
        local okp, pid = N("PLAYER::PLAYER_ID", "->i32")
        if okp and pid then
            N("PLAYER::SET_POLICE_IGNORE_PLAYER", "i32,b->", pid, true)
        end
        local function known(m: string): boolean
            local ok, valid = N("STREAMING::IS_MODEL_VALID", "u64->b", vise.mm3_64(m))
            return ok and valid == true
        end
        local peds = {}
        for _, m in DECK.ped_models do
            if #peds < DECK.ped_kinds and known(m) then
                table.insert(peds, m)
            end
        end
        groups = stage_groups(S, peds)
        local missing, seen, total = {}, {}, 0
        for _, g in groups do
            total += #g[3]
            for _, p in g[3] do
                if not seen[p[1]] then
                    seen[p[1]] = true
                    if not known(p[1]) then
                        table.insert(missing, p[1] ~= "" and p[1] or "a person")
                    end
                end
            end
        end
        log("stage: %d pieces, people as %s", total, #S.peds > 0 and table.concat(peds, ", ") or "nobody")
        if #missing > 0 then
            give_up("the game doesn't have " .. table.concat(missing, ", "))
        end
    end)), "drawing up the stage", 0, name)
    if S.road then
        local names = {}
        for m in ROADSIDE:gmatch("%S+") do
            table.insert(names, m:sub(1, 4) == "veg_" and m or "prop_am_" .. m)
        end
        local todo, ok_things, ok_cars, at = #names + #ROAD_CARS, {}, {}, 0
        add(guarded(function(_)
            for _ = 1, 40 do -- (all at once would take too long for one frame)
                at += 1
                if at > todo then
                    log("road: %d of %d things and %d of %d cars are in the game", #ok_things, #names, #ok_cars, #ROAD_CARS)
                    if #ok_things < #names * 0.8 or #ok_cars < #ROAD_CARS * 0.8 then
                        give_up("too many of the road's models aren't in the game")
                        return true
                    end
                    stage.road = { things = ok_things, cars = ok_cars, row = -1, queue = {}, next = 1, live = {}, first = 1, held = {}, first_held = 1, n_wait = 0,
                                   came = 0, lost = 0, late = 0, sum_ms = 0.0, max_ms = 0.0 }
                    stage_start("rehearse", 0)
                    return true
                end
                local thing = at <= #names
                local m = thing and names[at] or ROAD_CARS[at - #names]
                local ok, valid = N("STREAMING::IS_MODEL_VALID", "u64->b", vise.mm3_64(m))
                if ok and valid == true then
                    table.insert(thing and ok_things or ok_cars, m)
                end
            end
            return false
        end), "drawing up the road", 1, name)
        add(guarded(function(_)
            local R = stage.road
            if now_s() - step_t0 >= C.build_s then
                give_up(string.format("the road's start: %d pieces came within %d s", R.came, C.build_s))
                return true
            elseif not R.queue[1] and R.row < 0 or R.next <= #R.queue or R.n_wait > 0 then
                return false
            end
            check(tag .. ".stage", R.lost == 0, string.format("the first %d pieces of the road after %.1f s, %d never came", R.came, now_s() - step_t0, R.lost))
            R.came, R.lost, R.late, R.sum_ms, R.max_ms = 0, 0, 0, 0.0, 0.0
            return true
        end), "building the road's start", 12, name)
        add(guarded(wait_s(C.look_s)), "building the road's start", C.look_s, name)
        add(guarded(wait_steady(tag, CFG.steady.scene_max_s)), "waiting for steady frames", 0, name)
        add(guarded(once(function()
            stage_start("play", length)
        end)), "driving", 0, name)
        return
    end
    for gi, g in stage_groups(S, {}) do
        if #g[3] == 0 then
            continue
        end
        add(guarded(stage_place(tag, function() return groups[gi] end, give_up)), "building the stage", math.ceil(#g[3] / 60), name)
        add(guarded(function(_)
            if now_s() - step_t0 < C.look_s then
                return false
            end
            local _, med = frames_steady(C.look_s - 1)
            log("stage: %.1f ms a frame with the %s", med, groups[gi][1])
            last = med
            if gi == 3 then
                bare = med
            elseif gi >= 4 and gi <= 6 then
                -- the cars rest on their wheels, the people on the floor: from here on they stay where they are
                -- (a blast knocked a person over in the first run)
                for _, h in stage[groups[gi][2]] do
                    N("ENTITY::FREEZE_ENTITY_POSITION", "h,b->", h, true)
                end
            end
            return true
        end), "building the stage", C.look_s, name)
    end
    add(guarded(once(function()
        local off = 0.0
        for i, h in stage.cars do
            off = math.max(off, stage_off(h, S.cars[i][1], S.cars[i][2]) or 0)
        end
        local text = string.format("%.1f ms a frame with everything, %.1f ms without cars and people; cars up to %.2f m off their marks", last, bare, off)
        if bare > 0 and last > bare * C.slower then
            give_up("far too slow: " .. text)
            return
        end
        check(tag .. ".stage", off < 1.0, text)
        stage_start("rehearse", S.rehearse_s)
    end)), "building the stage", 0, name)
    add(guarded(wait_s(S.rehearse_s)), "rehearsing, so every effect has been drawn once", S.rehearse_s, name)
    add(guarded(once(function()
        stage.mode = "off"
        N("FIRE::STOP_FIRE_IN_RANGE", "v3,f32->", stage.x, stage.y + 30.0, stage.z, 80.0)
        for _, h in stage.spare do
            table.insert(trash, h)
        end
        stage.spare = {}
    end)), "rehearsing, so every effect has been drawn once", 0, name)
    add(guarded(wait_s(S.calm_s)), "letting the smoke clear", S.calm_s, name)
    add(guarded(wait_steady(tag, CFG.steady.scene_max_s)), "waiting for steady frames", 0, name)
    add(guarded(once(function()
        stage_start("play", length)
    end)), "action", 0, name)
end

-- After it was measured: did everything happen, and when it should, and is everybody still where they were put?
local function stage_result(tag: string)
    local S = stage.plan
    if S.road and stage.road then
        local R = stage.road
        check(tag .. ".action", stage.blasts == S.n_blasts and R.lost <= R.came // 50, string.format(
            "%d pieces of road came, on average %.0f ms after they were asked for, at most %.0f ms; %d of them late, %d never came; %d of %d blasts",
            R.came, R.sum_ms / math.max(1, R.came), R.max_ms, R.late, R.lost, stage.blasts, S.n_blasts))
        return
    end
    local there, off, gone = 0, 0.0, 0
    for _, h in stage.props do
        local ok, exists = N("ENTITY::DOES_ENTITY_EXIST", "h->b", h)
        gone += ok and exists and 0 or 1
    end
    for i, h in stage.peds do
        local d = stage_off(h, S.peds[i][1], S.peds[i][2])
        if d then
            there, off = there + 1, math.max(off, d)
        end
    end
    -- (explosions may break things)
    check(tag .. ".action", stage.cars_hit == #S.order and stage.blasts == S.n_blasts and stage.late < 0.5 and there == #S.peds and off < 1.0 and (gone == 0 or #S.order > 0), string.format(
        "%d of %d cars, %d of %d blasts, %d shots; at most %.0f ms late; %d of %d people, up to %.2f m off their marks; %d of %d things gone", stage.cars_hit, #S.order,
        stage.blasts, S.n_blasts, stage.shots, stage.late * 1000, there, #S.peds, off, gone, #stage.props))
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

    if sc.spot == "sea" then
        sea_steps(add, guarded, skip_scene, st, sc)
    end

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
            local wait = (base_crowd == "drive" or base_crowd == "walk" or base_crowd == "action") and 0
                or (base_crowd == "empty") and CFG.clear_s
                or CFG.settle_s
            local what = base_crowd == "empty" and "clearing the area"
                or base_crowd == "drive" and "getting ready to drive"
                or base_crowd == "walk" and "getting ready to walk"
                or base_crowd == "action" and "building the stage"
                or (prev_crowd == "empty" and "letting people and traffic come back" or "changing the crowd")
            add(guarded(once(function() set_slow(false); set_crowd(base_crowd, st.at, sc.id) end)), what, 0, name)
            if base_crowd == "drive" then
                drive_steps(add, guarded, st, sc.id, name, sc)
            elseif base_crowd == "walk" then
                walk_steps(add, guarded, skip_scene, st, sc.id, name, CFG.walk, sc.measure_s or CFG.measure_s)
            elseif base_crowd == "action" then
                stage_steps(add, guarded, skip_scene, STAGES[sc.stage], sc.id, name, sc.measure_s or CFG.measure_s)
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
        add(guarded(measure(name, si, length, sc.shot == ph or sc.shot == true and ph == "populated")),
            base_crowd == "drive" and "measuring while driving" or "measuring", length, name)
        if base_crowd == "drive" or base_crowd == "walk" and pi == #sc.phases then
            add(guarded(once(stop_drive)), base_crowd == "walk" and "end of the walk" or "parking the car", 0, name)
        end
        if base_crowd == "action" then
            if STAGES[sc.stage].road then -- what was asked for last may still come
                add(guarded(function(_)
                    stage.mode = "drain"
                    return not stage.road or stage.road.n_wait == 0 or now_s() - step_t0 >= 5
                end), "clearing the stage", 0, name)
            end
            add(guarded(once(function() stage_result(sc.id) end)), "clearing the stage", 0, name)
            add(once(stop_stage), "clearing the stage", 0, name) -- also when the scene was given up
            add(function(_) return #trash == 0 or now_s() - step_t0 >= 30 end, "clearing the stage", 4, name)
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
local hud_every_frame = hud_ok and not vise.ui.now_and_then -- vi-bench's own host draws the panel a few times a second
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

local function note_shown(t: number)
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
end

if hud_ok then
    vise.ui.on_hud(function()
        local t = now_s()
        if hud_every_frame then
            note_shown(t)
        end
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
    if not hud_every_frame then
        note_shown(t) -- there is one tick in every frame
    end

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
    stage_tick()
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
    -- no tick comes any more: whatever still stands goes now
    for id in orphans do
        N("VISE::_CREATE_RELEASE", "u32->b", id)
    end
    for _, h in trash do
        -- only what is still the script's: taking back more than 400 at once crashes the game, which deletes the
        -- others by itself as soon as the character is 300 m away
        local ok, own = N("ENTITY::IS_ENTITY_A_MISSION_ENTITY", "h->b", h)
        if ok and own and vise.native.handle_valid(h) then
            delete_entity(h)
        end
    end
end)

log("loaded; %d scenes; Ctrl+F8 runs them, Ctrl+F9 saves the indoor spot; checklist %s; autorun token %s",
    #SCENES, hud_ok and "on" or "off (no UI bridge)", tostring(AUTORUN_TOKEN) .. "; scenes version " .. SCENES_VERSION)
