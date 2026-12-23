# Upscalers: DLSS and FSR

**NVIDIA DLSS / DLAA** and **AMD FSR 3.1 / 4** (Video → upscaler) are **not bundled**. Press **Install** under the switch
(start screen Settings or the in-game menu, x86-64 Windows and Linux): the files come from NVIDIA's and AMD's own GitHub,
are checked against fixed checksums and go into your data folder, under their makers' licenses.

- **DLSS / DLAA** needs an NVIDIA RTX GPU. **Install DLSS / DLAA** (about 65 MB, also Frame Generation) shows on an NVIDIA
  card without the files; restart afterwards. On other GPUs the switch is greyed out and no install is offered.
- **FSR 3.1 / 4** works on any GPU. On Windows **Install FSR 3.1 / 4** (about 35 MB) gets AMD's signed DLLs; on Linux
  x86_64 **Install FSR 4** gets a native build of FSR 4 (about 70 MB, checked against the release's SHA256SUMS). No restart.

You can also put `nvngx_dlss*.dll` / `libnvidia-ngx-dlss*.so.*` beside the exe or in the data folder yourself, and
`amd_fidelityfx_loader_vk.dll` + `amd_fidelityfx_upscaler_vk.dll` beside the exe or in `<data folder>/fsr/`.

**Upgrading from 0.9.0:** the first start looks for the DLSS and FSR files you already have and uses them: in the folder you
updated, in the old SkywardRecomp folder next to the new one or in Downloads (Windows), and inside the 0.9.0 AppImage if it
is still in the same folder, Downloads or Applications (Linux, DLSS). The in-app update replaces the AppImage, so after it
on Linux press **Install DLSS / DLAA** once. Files found outside
the program's own folder are used only when they are exactly NVIDIA's and AMD's (SHA-256). FSR 4 installed on Linux stays
installed.

**It is on by default** where it can run: with the Upscaler left on its default (Reset this page puts it back), a card with 8 GB or more of video memory that runs DLSS (RTX) or FSR (any GPU with the runtime above) uses it, DLSS first; the FSR row is then FSR in its Native AA mode. Pick any other upscaler (or switch the engine off) and your choice stays. Cards with less memory, and integrated GPUs, keep the plain upscaler.

