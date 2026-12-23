// Gamepad mappings for the Mayflash DolphinBar in Game Controller mode (Home + Up on the bar, LEDs 1-4), from
// SDL_GameControllerDB (https://github.com/mdqinc/SDL_GameControllerDB, zlib licence, Copyright (C) 1997-2025 Sam
// Lantinga). SDL's own built-in table has no entry for it, so on its own it is only a joystick to SDL and the game
// reads gamepads only (SKY-65). In that mode the bar reports (Mayflash's mode sheet): Wii Remote d-pad = hat, 1 = b0,
// 2 = b1, A = b2, B = b3, Minus = b4, Plus = b5, Z = b6, C = b7, Home = b11, nunchuk stick = a0 / a1, the IR camera =
// a2 / a3 (so pointing the remote steers the right stick). It reports no accelerometer or gyro in this mode.
// Registered by input_load_user_mappings() before the player's gamecontrollerdb.txt, which can override them.
// builder/crates/repotests/tests/text_checks.rs checks the format.
#pragma once

static const char *const k_dolphinbar_mappings[] = {
    "03000000790000000318000000000000,Mayflash Wii DolphinBar,a:b2,b:b3,back:b8,dpdown:h0.4,dpleft:h0.8,dpright:h0.2,"
    "dpup:h0.1,guide:b11,leftshoulder:b4,lefttrigger:b6,leftx:a0,lefty:a1,rightshoulder:b5,righttrigger:b7,rightx:a2,"
    "righty:a3,start:b9,x:b0,y:b1,platform:Windows,",
    "03000000790000000318000000010000,Mayflash Wii DolphinBar,a:b8,b:b12,back:b32,dpdown:h0.4,dpleft:h0.8,dpright:h0.2,"
    "dpup:h0.1,guide:b44,leftshoulder:b16,lefttrigger:b24,leftx:a0,lefty:a4,rightshoulder:b20,righttrigger:b28,"
    "rightx:a8,righty:a12,start:b36,x:b0,y:b4,platform:Mac OS X,",
    "03000000790000000318000011010000,Mayflash Wii DolphinBar,a:b2,b:b3,back:b8,dpdown:h0.4,dpleft:h0.8,dpright:h0.2,"
    "dpup:h0.1,guide:b11,leftshoulder:b4,lefttrigger:b6,leftx:a0,lefty:a1,rightshoulder:b5,righttrigger:b7,rightx:a2,"
    "righty:a3,start:b9,x:b0,y:b1,platform:Linux,",
};
