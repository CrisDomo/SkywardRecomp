# Randomizer (experimental)

The **Randomizer** tab under **Mods** (start screen and F1 menu) turns your game files into a randomized Skyward Sword HD in one press. SkywardRecomp has no randomizer of its own: it fetches sshd-rando (the SSHD randomizer, needs the 1.0.1 update), runs it on your own game files, installs the result and builds the game code for it. Nothing of your game is sent anywhere.

1. Pick a **style** on the first page: Beginner, Classic, Adventure or Chaos (or one of your own, saved under Customize). A style is a complete set of settings, so a beginner never has to read a single option.
2. Press **Create my game**. The first time it downloads the randomizer (about 100 MB) and prepares the game files it needs (3 GB; the music and the films are left out). Then it makes a world from the seed and settings, installs it, and has the game code built. After that a new game takes about a minute plus the build. Your normal game and its saves are never touched: a randomized game keeps its saves apart.
3. **Your games** lists what you made: **Switch to this** installs it and builds its game code (only one randomized game is on at a time), **More** copies a share code for a friend, reuses its settings, opens its spoiler log, or deletes it.
4. **Customize** has everything the generator offers, in plain groups: the basics, shuffled items, dungeons and keys, entrances, starting gear, difficulty, hints, shortcuts, look and sound, expert tricks, skipped places, and a search over all of them. Every setting has a **Random** choice. Starting gear and skipped places are lists you edit. **Undo changes** goes back to the style you started from; **Save as style** keeps your set on the first page; **Share** copies a code (paste it with **Paste their code** on another PC to play the same world), or reads a settings file from sshd-rando.
5. **Advanced tools** has the randomizer program (update, folder), the Archipelago connection for playing with friends (the port, code and memory ranges are under **Show connection details**) and other ways to play.

A seed (type one or leave it empty for a new one every time) is the text a game is made from: the same seed and settings give the same game. Codes from friends need the same randomizer version. A folder made by any other randomizer's own patcher still installs on the Mods page (**From Folder**). For the Archipelago world, turn on **Archipelago connection** under Advanced tools and give the client the details from **Show connection details**.

Experimental. The game code builder lifts the patched `main`, `sdk` and the mod's own module (`subsdk8`); a seed made by the generator has been played. The module is not initialized the way the console's loader does it, and the Archipelago client still needs an adapter for the bridge.

## Local memory bridge (experimental)

A port on this PC that tools such as an Archipelago client can use to read and write chosen parts of the game's memory. It is
off by default, listens on `127.0.0.1` only and needs a token. Switch it on on the Randomizer page; see [docs/bridge.md](bridge.md).

