# App icon art

`app-icon-master.png` is the home-screen and installed-app icon: an AI-generated image (ChatGPT, 2026-10-11) of a brass toothed cog around an amber eye. `make_icons.py` turns it into the sized files in `ui/icons/`, which the gateway embeds and serves.

The tray, the browser tab and the in-page logo are not this image. They are the vector mark drawn in `src/icon.rs`, because they change with the cabinet's state.
