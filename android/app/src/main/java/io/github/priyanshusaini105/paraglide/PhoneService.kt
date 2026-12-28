package io.github.priyanshusaini105.paraglide

import android.Manifest
import android.accessibilityservice.AccessibilityService
import android.accessibilityservice.GestureDescription
import android.app.KeyguardManager
import android.content.Intent
import android.content.pm.PackageManager
import android.graphics.Bitmap
import android.graphics.Path
import android.graphics.PixelFormat
import android.graphics.Rect
import android.net.Uri
import android.os.Bundle
import android.os.Handler
import android.os.Looper
import android.view.Display
import android.view.Gravity
import android.view.LayoutInflater
import android.view.MotionEvent
import android.view.View
import android.view.ViewConfiguration
import android.view.WindowManager
import android.view.accessibility.AccessibilityEvent
import android.view.accessibility.AccessibilityNodeInfo
import android.view.accessibility.AccessibilityWindowInfo
import android.widget.Button
import android.widget.ImageButton
import android.widget.TextView
import android.widget.Toast
import org.json.JSONArray
import org.json.JSONObject
import java.io.ByteArrayOutputStream
import java.text.DateFormat
import java.util.Date
import java.util.concurrent.CompletableFuture
import java.util.concurrent.CountDownLatch
import java.util.concurrent.Executors
import java.util.concurrent.TimeUnit

/** Android's side of the agent: reads and presses the screen, and shows the small bar on top of it. */
class PhoneService : AccessibilityService(), Phone {
    companion object {
        /** The running service, when it is switched on. */
        @Volatile var on: PhoneService? = null
            private set
        /** For the app's own screen. Here and not in the service: the screen can be there first. */
        var onStatus: (() -> Unit)? = null
        const val MAX_NODES = 2500
    }

    private val main = Handler(Looper.getMainLooper())
    private val worker = Executors.newSingleThreadExecutor()
    private lateinit var store: Store
    private lateinit var llm: Llm
    private lateinit var voice: Voice
    @Volatile private var tools = Tools(emptyList())
    private var server: McpServer? = null
    private val pays = HashMap<String, Boolean>()

    @Volatile private var agent: Agent? = null

    // Main thread only.
    private var last: Outcome? = null
    private var bar: View? = null

    @Volatile private var answer: CompletableFuture<Boolean>? = null

    /** What the main screen shows too. */
    var status = ""
        private set

    override fun onServiceConnected() {
        store = Store(this)
        llm = Llm { store.key }
        voice = Voice(this, { store.stayOn }, ::heard, ::hearing, ::drawMic)
        store.wasOn = true
        showBar()
        on = this
        settingsChanged()
        onStatus?.invoke()
    }

    /** Another app came in front. The screen itself is read when it's needed. */
    override fun onAccessibilityEvent(event: AccessibilityEvent?) {
        val pkg = event?.packageName?.toString() ?: return
        if (event.eventType != AccessibilityEvent.TYPE_WINDOW_STATE_CHANGED || pkg == packageName || !store.offForPaying || !pays(pkg)) return
        Toast.makeText(this, getString(R.string.off_for_paying, label(pkg)), Toast.LENGTH_LONG).show()
        switchOff()
    }

    private fun label(pkg: String) = runCatching { packageManager.getApplicationLabel(packageManager.getApplicationInfo(pkg, 0)).toString() }.getOrDefault(pkg)

    private fun pays(pkg: String) = pays.getOrPut(pkg) {
        val upi = Intent(Intent.ACTION_VIEW, Uri.parse("upi://pay")).setPackage(pkg)
        // The phone's own parts (keyboard, status bar) have no launcher icon.
        packageManager.getLaunchIntentForPackage(pkg) != null && isPayApp(pkg, label(pkg), packageManager.queryIntentActivities(upi, 0).isNotEmpty())
    }

    /** Gives Accessibility up, until the user switches it on again. */
    fun switchOff() {
        stop()
        disableSelf()
    }

    /** Something was changed on the settings screen. */
    fun settingsChanged() {
        tools = Tools(store.servers)
        if (!store.stayOn) voice.stop()
        if (!store.mcp) {
            server?.close()
            server = null
        } else if (server == null) {
            val s = McpServer(store.mcpToken, McpServer.TOOLS, ::fromOutside)
            // The port may be another app's: say so rather than fail.
            server = try {
                s.start(McpServer.PORT)
                s
            } catch (e: java.io.IOException) {
                show(getString(R.string.mcp_no_port, McpServer.PORT))
                null
            }
        }
    }
    override fun onInterrupt() {}

    override fun onDestroy() {
        on = null
        onStatus?.invoke()
        stop()
        server?.close()
        server = null
        worker.shutdownNow()
        bar?.let { getSystemService(WindowManager::class.java).removeView(it) }
        super.onDestroy()
    }

    // ---- what you say

    fun listen() {
        if (checkSelfPermission(Manifest.permission.RECORD_AUDIO) != PackageManager.PERMISSION_GRANTED) {
            startActivity(Intent(this, MainActivity::class.java).addFlags(Intent.FLAG_ACTIVITY_NEW_TASK))
            return
        }
        voice.toggle()
    }

    /** What the microphone has to say. It never covers a question or what is being done. */
    private fun hearing(text: String) {
        if (agent == null && answer == null) show(text)
    }

    val listening get() = ::voice.isInitialized && voice.on

    /** Something you said or typed. The only place requests come from. */
    fun heard(said: String) {
        val busy = agent
        val asked = answer
        val open = voice.on && store.stayOn
        when {
            said.isBlank() -> {}
            busy != null && saysStop(said) -> stopWork()
            asked != null && saysYes(said, open) -> asked.complete(true)
            asked != null && words(said).firstOrNull() == "no" -> asked.complete(false)
            busy != null -> {
                busy.change(said) // before the answer, so a waiting step sees why it is off
                asked?.complete(false)
                llm.cancel()
                show(getString(R.string.changing, said))
            }
            saysStop(said) -> show(getString(R.string.idle))
            else -> start(said)
        }
    }

    /** [routine]: that one, with these inputs. [outside]: another program asks, which may not save routines. The end comes back in [ended]. */
    private fun start(said: String, routine: Pair<Routine, Map<String, String>>? = null, outside: Boolean = false): CompletableFuture<Outcome> {
        val ended = CompletableFuture<Outcome>()
        if (!outside) Routine.saveRequest(said)?.let {
            save(it)
            return ended
        }
        val a = Agent(this, DateFormat.getDateInstance(DateFormat.FULL).format(Date()), chat = llm::chat)
        agent = a
        show(if (outside) getString(R.string.from_outside, said) else said)
        worker.execute {
            var fixed: Routine? = null
            val out = try {
                leaveOwnScreen()
                val found = routine ?: store.routines.firstNotNullOfOrNull { r -> r.matches(said)?.let { r to it } }
                if (found == null) a.run(said) else a.replay(said, found.first.stepsWith(found.second)).also { o ->
                    // The model had to finish it: keep the steps that work now.
                    if (o.handedOver && o.how == "done" && !o.changed) fixed = Routine.learn(found.first.name, said, o.steps)?.takeIf { words(it.says) == words(found.first.says) }
                }
            } catch (e: Exception) {
                Outcome("error", e.message ?: e.javaClass.simpleName, said, emptyList())
            }
            fixed?.let { r -> runCatching { store.change { Routine.with(it, r) } } }
            main.post {
                agent = null
                if (out.how == "done" && !out.changed && out.steps.isNotEmpty()) last = out
                show(out.summary.ifEmpty { getString(R.string.done) })
                ended.complete(out)
            }
        }
        return ended
    }

    // ---- another AI app, over MCP. It can start and stop work; only the user can say yes to a risky step.

    @Volatile private var outside: CompletableFuture<Outcome>? = null

    private fun <T> onMain(f: () -> T): T {
        val r = CompletableFuture<T>()
        main.post { runCatching(f).fold(r::complete, r::completeExceptionally) }
        return try {
            r.get(10, TimeUnit.SECONDS)
        } catch (e: java.util.concurrent.ExecutionException) {
            throw e.cause ?: e
        }
    }

    private fun begin(said: String, routine: Pair<Routine, Map<String, String>>?): JSONArray {
        if (said.isBlank()) throw Failed("there is nothing to do in that")
        outside = onMain {
            if (agent != null) throw Failed("Paraglide is busy with something else. Call status, or stop.")
            start(said, routine, outside = true)
        }
        return state(45)
    }

    private fun state(waitS: Long): JSONArray {
        val o = try {
            outside?.get(waitS, TimeUnit.SECONDS)
        } catch (_: java.util.concurrent.TimeoutException) {
            null
        }
        return McpServer.text(
            when {
                answer != null -> "Waiting for the user to answer on the phone. Call status again."
                agent != null -> "Still working: $status\nCall status again."
                o != null -> "${o.how}: ${o.summary}\nSteps:\n${o.steps.joinToString("\n")}"
                else -> "Nothing is running."
            },
        )
    }

    private fun fromOutside(name: String, args: JSONObject): JSONArray = when (name) {
        "run_task" -> begin(tidy(args.optString("task"), 2000), null)
        "list_routines" -> McpServer.text(store.routines.joinToString("\n") { "${it.name}: ${it.says} (inputs: ${it.inputs})" }.ifEmpty { "No routines are saved." })
        "run_routine" -> {
            val want = args.optString("name")
            val r = store.routines.firstOrNull { words(it.name) == words(want) } ?: throw Failed("there is no routine called ${tidy(want, 60)}")
            val given = args.optJSONObject("inputs") ?: JSONObject()
            begin(r.example, r to r.inputs.mapValues { (k, v) -> tidy(given.optString(k, v), 1000) })
        }
        "see_screen" -> McpServer.text(screen().listing()).apply { picture()?.let { put(McpServer.picture(android.util.Base64.encodeToString(it.jpeg, android.util.Base64.NO_WRAP))) } }
        "status" -> state(20)
        "stop" -> {
            onMain { stop() }
            McpServer.text("Stopped.")
        }
        else -> throw Failed("no tool called $name")
    }

    val canSave get() = agent == null && last != null

    fun save(name: String) {
        val r = last?.let { Routine.learn(name, it.request, it.steps) }
        if (r == null) return show(getString(R.string.nothing_to_save))
        show(
            try {
                store.change { Routine.with(it, r) }
                last = null
                getString(R.string.saved, r.says)
            } catch (e: Exception) {
                getString(R.string.not_saved, e.message)
            },
        )
    }

    fun stop() {
        stopWork()
        if (::voice.isInitialized) voice.stop()
    }

    /** The microphone stays as it is. */
    private fun stopWork() {
        agent?.stop()
        answer?.complete(false)
        if (::llm.isInitialized) llm.cancel()
        tools.cancel()
    }

    // ---- the bar

    private fun showBar() {
        val themed = android.view.ContextThemeWrapper(this, R.style.App)
        val v = LayoutInflater.from(themed).inflate(R.layout.bar, android.widget.FrameLayout(themed), false)
        v.findViewById<Button>(R.id.stop).setOnClickListener {
            stopWork()
            show(getString(R.string.stopping))
        }
        // Not through another app's window drawn on top.
        v.findViewById<Button>(R.id.yes).apply { filterTouchesWhenObscured = true }.setOnClickListener { answer?.complete(true) }
        v.findViewById<Button>(R.id.no).setOnClickListener { answer?.complete(false) }
        val p = WindowManager.LayoutParams(
            WindowManager.LayoutParams.WRAP_CONTENT, WindowManager.LayoutParams.WRAP_CONTENT, WindowManager.LayoutParams.TYPE_ACCESSIBILITY_OVERLAY,
            WindowManager.LayoutParams.FLAG_NOT_FOCUSABLE or WindowManager.LayoutParams.FLAG_NOT_TOUCH_MODAL, PixelFormat.TRANSLUCENT,
        )
        p.title = getString(R.string.app_name)
        place(v, p)
        getSystemService(WindowManager::class.java).addView(v, p)
        bar = v
        v.findViewById<ImageButton>(R.id.mic).apply {
            setOnClickListener { listen() }
            setOnTouchListener(Drag(v, p))
        }
        drawMic()
        show("")
    }

    /** To its side of the screen, where the user left it; the words open towards the middle. */
    private fun place(v: View, p: WindowManager.LayoutParams) {
        p.gravity = Gravity.TOP or if (store.barLeft) Gravity.LEFT else Gravity.RIGHT
        p.x = (8 * resources.displayMetrics.density).toInt()
        p.y = (store.barDown * getSystemService(WindowManager::class.java).currentWindowMetrics.bounds.height()).toInt()
        v.layoutDirection = if (store.barLeft) View.LAYOUT_DIRECTION_RTL else View.LAYOUT_DIRECTION_LTR
    }

    override fun onConfigurationChanged(c: android.content.res.Configuration) {
        super.onConfigurationChanged(c)
        // Turned, or light to dark: draw it again.
        bar?.let { getSystemService(WindowManager::class.java).removeView(it) } ?: return
        val was = status
        showBar()
        show(was)
    }

    /** The microphone is also the handle: move it and the bar comes along, then goes to the nearest side. */
    private inner class Drag(private val v: View, private val p: WindowManager.LayoutParams) : View.OnTouchListener {
        private var x = 0f
        private var y = 0f
        private var from = 0 to 0
        private var moving = false

        override fun onTouch(mic: View, e: MotionEvent): Boolean {
            val wm = getSystemService(WindowManager::class.java)
            val screen = wm.currentWindowMetrics.bounds
            when (e.actionMasked) {
                MotionEvent.ACTION_DOWN -> {
                    x = e.rawX
                    y = e.rawY
                    from = p.x to p.y
                    moving = false
                    mic.isPressed = true
                }
                MotionEvent.ACTION_MOVE -> {
                    val (dx, dy) = e.rawX - x to e.rawY - y
                    if (!moving && kotlin.math.hypot(dx, dy) < ViewConfiguration.get(mic.context).scaledTouchSlop) return true
                    moving = true
                    mic.isPressed = false
                    p.x = (from.first + if (store.barLeft) dx else -dx).toInt()
                    p.y = (from.second + dy).toInt().coerceIn(0, maxOf(0, screen.height() - v.height))
                    wm.updateViewLayout(v, p)
                }
                MotionEvent.ACTION_UP, MotionEvent.ACTION_CANCEL -> {
                    mic.isPressed = false
                    if (moving) {
                        store.barLeft = e.rawX < screen.width() / 2
                        store.barDown = p.y / screen.height().toFloat()
                        place(v, p)
                        wm.updateViewLayout(v, p)
                    } else if (e.actionMasked == MotionEvent.ACTION_UP) mic.performClick()
                }
            }
            return true
        }
    }

    /** Filled while it listens. */
    private fun drawMic() {
        bar?.findViewById<ImageButton>(R.id.mic)?.run {
            isActivated = listening
            contentDescription = getString(if (listening) R.string.mic_stop else R.string.mic)
        }
        onStatus?.invoke()
    }

    private fun show(text: String) {
        status = text
        bar?.let { v ->
            val asking = answer != null
            fun set(id: Int, on: Boolean) {
                v.findViewById<View>(id).visibility = if (on) View.VISIBLE else View.GONE
            }
            v.findViewById<TextView>(R.id.status).text = text
            set(R.id.status, text.isNotEmpty())
            set(R.id.stop, agent != null && !asking) // No ends it too
            set(R.id.gap, agent != null || asking)
            set(R.id.yes, asking)
            set(R.id.no, asking)
            main.removeCallbacksAndMessages(bar)
            // The last word stays a while, then only the microphone is left.
            if (agent == null && text.isNotEmpty()) main.postDelayed({ if (agent == null && status == text) show("") }, bar, 12_000)
        }
        onStatus?.invoke()
    }

    // ---- Phone: called from the worker thread

    override fun status(text: String) {
        main.post { if (agent != null && answer == null) show(text) }
    }

    override fun tools() = tools.listing
    override fun readOnly(tool: String) = tools.readOnly(tool)
    override fun use(tool: String, args: String) = tools.use(tool, args)

    override fun ask(step: String): Boolean {
        val f = CompletableFuture<Boolean>()
        answer = f
        main.post { show(getString(if (listening && store.stayOn) R.string.ask_open else R.string.ask, step)) }
        try {
            for (i in 0 until 5 * 60 * 5) {
                if (agent?.interrupted == true) return false
                try {
                    return f.get(200, TimeUnit.MILLISECONDS)
                } catch (_: java.util.concurrent.TimeoutException) {
                }
            }
            return false
        } finally {
            answer = null
            main.post { if (agent != null) show(getString(R.string.working)) }
        }
    }

    private fun front(): AccessibilityNodeInfo? {
        if (getSystemService(KeyguardManager::class.java).isKeyguardLocked) throw IllegalStateException(getString(R.string.locked))
        val w = windows.filter { it.type != AccessibilityWindowInfo.TYPE_ACCESSIBILITY_OVERLAY && it.type != AccessibilityWindowInfo.TYPE_INPUT_METHOD }
        return (w.firstOrNull { it.isFocused } ?: w.firstOrNull { it.isActive })?.root ?: rootInActiveWindow
    }

    /** Paraglide never reads or presses itself. */
    private fun frontApp() = front()?.takeIf { it.packageName != packageName }

    private fun leaveOwnScreen() {
        if (front()?.packageName != packageName) return
        performGlobalAction(GLOBAL_ACTION_HOME)
        for (i in 0 until 20) {
            Thread.sleep(50)
            if (front()?.packageName != packageName) return
        }
    }

    @Suppress("DEPRECATION") // labeledBy: its replacement needs Android 16
    override fun screen(): Screen {
        val root = frontApp() ?: return Screen()
        val title = root.window?.title ?: root.packageName
        var left = MAX_NODES
        fun copy(n: AccessibilityNodeInfo, depth: Int): Node? {
            if (left-- <= 0 || depth > 60 || !n.isVisibleToUser) return null
            val r = Rect().also(n::getBoundsInScreen)
            val chrome = n.extras?.getString("AccessibilityNodeInfo.chromeRole")
            return Node(
                cls = n.className?.toString().orEmpty(),
                text = if (n.isPassword || n.isShowingHintText) "" else n.text?.toString().orEmpty(),
                desc = n.contentDescription?.toString().orEmpty(),
                hint = (n.hintText ?: n.labeledBy?.text)?.toString().orEmpty(),
                id = n.viewIdResourceName?.substringAfterLast('/').orEmpty(),
                clickable = n.isClickable, editable = n.isEditable, password = n.isPassword, link = chrome == "link",
                checked = if (n.isCheckable) checked(n) else null, selected = n.isSelected, enabled = n.isEnabled,
                bounds = Box(r.left, r.top, r.right, r.bottom), handle = n,
                children = (0 until n.childCount).mapNotNull { i -> n.getChild(i)?.let { copy(it, depth + 1) } },
            )
        }
        return copy(root, 0)?.let { Screen.of(title.toString(), it) } ?: Screen(title.toString())
    }

    @Suppress("DEPRECATION") // its replacement needs Android 16
    private fun checked(n: AccessibilityNodeInfo) = n.isChecked

    private fun node(e: Element): AccessibilityNodeInfo {
        val n = e.handle as AccessibilityNodeInfo
        if (!n.refresh()) throw Failed("it has just gone from the screen")
        return n
    }

    override fun press(e: Element) {
        val n = node(e)
        if (n.isClickable && n.performAction(AccessibilityNodeInfo.ACTION_CLICK)) return
        val r = Rect().also(n::getBoundsInScreen)
        clickAt(r.centerX(), r.centerY())
    }

    override fun fill(e: Element, text: String) {
        val n = node(e)
        if (n.isPassword) throw Failed("passwords are the user's to type")
        n.performAction(AccessibilityNodeInfo.ACTION_FOCUS)
        val args = Bundle().apply { putCharSequence(AccessibilityNodeInfo.ACTION_ARGUMENT_SET_TEXT_CHARSEQUENCE, text) }
        if (!n.performAction(AccessibilityNodeInfo.ACTION_SET_TEXT, args)) throw Failed("this field doesn't take text; tap it first")
        // It lands a moment later; a field may also reformat it, so "holds something" is enough.
        for (i in 0 until 20) {
            if (text.isEmpty() || n.refresh() && !n.isShowingHintText && !n.text.isNullOrEmpty()) return
            Thread.sleep(40)
        }
        throw Failed("the field is still empty after filling it")
    }

    override fun clickAt(x: Int, y: Int) = gesture(60) { moveTo(x.toFloat(), y.toFloat()) }

    private fun gesture(ms: Long, draw: Path.() -> Unit) {
        frontApp() ?: throw Failed("no app is in front")
        val done = CountDownLatch(1)
        var ok = false
        val g = GestureDescription.Builder().addStroke(GestureDescription.StrokeDescription(Path().apply(draw), 0, ms)).build()
        val sent = dispatchGesture(
            g,
            object : GestureResultCallback() {
                override fun onCompleted(d: GestureDescription?) {
                    ok = true
                    done.countDown()
                }

                override fun onCancelled(d: GestureDescription?) = done.countDown()
            },
            null,
        )
        if (!sent || !done.await(3, TimeUnit.SECONDS) || !ok) throw Failed("the touch didn't go through")
    }

    override fun scroll(pages: Int) {
        val root = frontApp() ?: throw Failed("no app is in front")
        var best: AccessibilityNodeInfo? = null
        var area = 0L
        fun look(n: AccessibilityNodeInfo, depth: Int) {
            if (depth > 60 || !n.isVisibleToUser) return
            val r = Rect().also(n::getBoundsInScreen)
            val a = r.width().toLong() * r.height()
            if (n.isScrollable && a > area) {
                best = n
                area = a
            }
            for (i in 0 until n.childCount) n.getChild(i)?.let { look(it, depth + 1) }
        }
        look(root, 0)
        val r = Rect().also { (best ?: root).getBoundsInScreen(it) }
        val how = if (pages > 0) AccessibilityNodeInfo.ACTION_SCROLL_FORWARD else AccessibilityNodeInfo.ACTION_SCROLL_BACKWARD
        for (i in 0 until kotlin.math.abs(pages)) {
            if (best?.performAction(how) != true) {
                if (best != null) return // the end of it
                val (from, to) = (r.top + r.height() * 0.75f to r.top + r.height() * 0.25f).let { if (pages > 0) it else it.second to it.first }
                gesture(300) {
                    moveTo(r.exactCenterX(), from)
                    lineTo(r.exactCenterX(), to)
                }
            }
            Thread.sleep(350)
        }
    }

    override fun key(name: String) {
        val ok = when (name) {
            "back" -> performGlobalAction(GLOBAL_ACTION_BACK)
            "home" -> performGlobalAction(GLOBAL_ACTION_HOME)
            "recents" -> performGlobalAction(GLOBAL_ACTION_RECENTS)
            "notifications" -> performGlobalAction(GLOBAL_ACTION_NOTIFICATIONS)
            else -> frontApp()?.findFocus(AccessibilityNodeInfo.FOCUS_INPUT)?.performAction(AccessibilityNodeInfo.AccessibilityAction.ACTION_IME_ENTER.id) == true
        }
        if (!ok) throw Failed(if (name == "enter") "no field has the focus" else "the phone refused it")
    }

    override fun open(target: String) {
        webAddress(target)?.let { return launch(Intent(Intent.ACTION_VIEW, Uri.parse(it)).addCategory(Intent.CATEGORY_BROWSABLE)) }
        val apps = packageManager.queryIntentActivities(Intent(Intent.ACTION_MAIN).addCategory(Intent.CATEGORY_LAUNCHER), 0).filter { it.activityInfo.packageName != packageName }
        val names = apps.map { it.loadLabel(packageManager).toString() }
        val i = pickApp(names, target) ?: throw Failed("no app called \"${tidy(target, 60)}\" is installed")
        launch(packageManager.getLaunchIntentForPackage(apps[i].activityInfo.packageName) ?: throw Failed("${names[i]} can't be opened"))
    }

    override fun search(words: String) = launch(Intent(Intent.ACTION_VIEW, Uri.parse("https://www.google.com/search").buildUpon().appendQueryParameter("q", words).build()))

    private fun launch(i: Intent) = try {
        startActivity(i.addFlags(Intent.FLAG_ACTIVITY_NEW_TASK))
    } catch (_: android.content.ActivityNotFoundException) {
        throw Failed("no app opens that")
    }

    override fun picture(): Picture? {
        frontApp() ?: return null
        val got = CompletableFuture<Bitmap?>()
        takeScreenshot(
            Display.DEFAULT_DISPLAY, { it.run() },
            object : TakeScreenshotCallback {
                override fun onSuccess(s: ScreenshotResult) {
                    val b = s.hardwareBuffer.use { h -> Bitmap.wrapHardwareBuffer(h, s.colorSpace)?.copy(Bitmap.Config.ARGB_8888, false) }
                    got.complete(b)
                }

                override fun onFailure(code: Int) {
                    got.complete(null)
                }
            },
        )
        val full = runCatching { got.get(3, TimeUnit.SECONDS) }.getOrNull() ?: return null
        val scale = maxOf(1f, maxOf(full.width, full.height) / 1280f)
        val small = Bitmap.createScaledBitmap(full, (full.width / scale).toInt(), (full.height / scale).toInt(), true)
        val out = ByteArrayOutputStream()
        small.compress(Bitmap.CompressFormat.JPEG, 70, out)
        return Picture(out.toByteArray(), small.width, small.height, scale)
    }
}
