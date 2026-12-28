# Paraglide for Android

Controls the phone by voice, on its own: no computer needed. Android 11 or newer.

    export JAVA_HOME=/path/to/jdk17+ ANDROID_HOME=/path/to/sdk
    ./gradlew assembleDebug testDebugUnitTest lintDebug

The APK is `app/build/outputs/apk/debug/app-debug.apk` (CI attaches one to every run). Install it, open
it and follow its three steps: OpenRouter key, microphone, Accessibility.

**"App blocked to protect your device"?** That is Google Play Protect. It blocks apps that ask for Accessibility
when they are installed from a browser, a chat or a file manager, and Paraglide needs Accessibility to press things.
Install over USB instead: turn on USB debugging in the phone's Developer options, plug it in, then

    adb install app/build/outputs/apk/debug/app-debug.apk

**Talking.** Tap the microphone once and talk as often as you like; tap again to stop. It also stops after five quiet
minutes or when the screen goes dark. Drag the microphone to move the bar. One request per tap instead: Settings, Keep listening.

**Payment apps** may refuse to work while an app like this has Accessibility, and Paraglide doesn't try to hide it. It
switches itself off when you open a UPI or bank app. Turn it on again in the app or from Quick Settings. Android
asks for its own settings page then; to make it one tap, allow it once from a computer:

    adb shell pm grant io.github.priyanshusaini105.paraglide android.permission.WRITE_SECURE_SETTINGS

**MCP, both ways.** *Connected tools* gives Paraglide the tools of other MCP servers (https, with an access token if
it needs one; signing in with OAuth isn't supported). It asks before every tool that the server doesn't mark as read-only.
*Use from a computer* lets Claude Code or another AI app use the phone through `adb forward`; Settings shows the commands.
It is off at first, listens on the phone itself only, needs the token, and can't answer Yes for you.

- `Core.kt`, `Agent.kt`, `Routines.kt`: what the model may do, the loop, saved routines. Plain Kotlin, tested in `src/test`.
- `PhoneService.kt`: Android's accessibility service, which reads and presses the screen, and the bar on top.
- `Mcp.kt`: the MCP client and server, also plain Kotlin. `Switch.kt`: off and on, and the Quick Settings tile.
- `Voice.kt`, `Llm.kt`, `Store.kt`, `MainActivity.kt`, `SettingsActivity.kt`: speech, OpenRouter, private storage, the app's own screens.

Risky steps (sending, calling, buying, deleting, giving permissions...) always wait for a Yes on the phone,
in routines too. Password fields are never read or filled in.
