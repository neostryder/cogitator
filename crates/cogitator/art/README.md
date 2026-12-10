# App icon art

`app-icon-master.png` is the source image for the home-screen and installed-app icons. `make_icons.py` generates the files in `../ui/icons/`, which the gateway embeds and serves.

The tray, the browser tab and the in-page logo are not this image. They are the vector mark drawn in `src/icon.rs`, because they change with the cabinet's state.
