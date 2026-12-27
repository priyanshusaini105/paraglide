# Paraglide for Android

Controls the phone by voice, on its own: no computer needed. Android 11 or newer.

    export JAVA_HOME=/path/to/jdk17+ ANDROID_HOME=/path/to/sdk
    ./gradlew assembleDebug testDebugUnitTest lintDebug

The APK is `app/build/outputs/apk/debug/app-debug.apk` (CI attaches one to every run). Install it, open
it and follow its three steps: OpenRouter key, microphone, Accessibility.

- `Core.kt`, `Agent.kt`, `Routines.kt`: what the model may do, the loop, saved routines. Plain Kotlin, tested in `src/test`.
- `PhoneService.kt`: Android's accessibility service, which reads and presses the screen, and the bar on top.
- `Voice.kt`, `Llm.kt`, `Store.kt`, `MainActivity.kt`: speech, OpenRouter, private storage, the app's own screen.

Risky steps (sending, calling, buying, deleting, giving permissions...) always wait for a Yes on the phone,
in routines too. Password fields are never read or filled in.
