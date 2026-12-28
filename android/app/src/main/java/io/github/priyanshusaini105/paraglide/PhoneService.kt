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
import android.view.View
import android.view.WindowManager
import android.view.accessibility.AccessibilityEvent
import android.view.accessibility.AccessibilityNodeInfo
import android.view.accessibility.AccessibilityWindowInfo
import android.widget.Button
import android.widget.ImageButton
import android.widget.TextView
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
        voice = Voice(this, ::heard, ::show)
        showBar()
        on = this
        onStatus?.invoke()
    }

    override fun onAccessibilityEvent(event: AccessibilityEvent?) {} // the screen is read when it's needed
    override fun onInterrupt() {}

    override fun onDestroy() {
        on = null
        onStatus?.invoke()
        stop()
        if (::voice.isInitialized) voice.close()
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
        voice.listen()
    }

    /** Something you said or typed. The only place requests come from. */
    fun heard(said: String) {
        val busy = agent
        val asked = answer
        when {
            said.isBlank() -> {}
            busy != null && saysStop(said) -> stop()
            asked != null && saysYes(said) -> asked.complete(true)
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

    private fun start(said: String) {
        Routine.saveRequest(said)?.let { return save(it) }
        val a = Agent(this, DateFormat.getDateInstance(DateFormat.FULL).format(Date()), chat = llm::chat)
        agent = a
        show(said)
        worker.execute {
            var fixed: Routine? = null
            val out = try {
                leaveOwnScreen()
                val found = store.routines.firstNotNullOfOrNull { r -> r.matches(said)?.let { r to it } }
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
            }
        }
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
        agent?.stop()
        answer?.complete(false)
        if (::llm.isInitialized) llm.cancel()
        if (::voice.isInitialized) voice.cancel()
    }

    // ---- the bar

    private fun showBar() {
        val themed = android.view.ContextThemeWrapper(this, R.style.App)
        val v = LayoutInflater.from(themed).inflate(R.layout.bar, android.widget.FrameLayout(themed), false)
        v.findViewById<ImageButton>(R.id.mic).setOnClickListener { listen() }
        v.findViewById<Button>(R.id.stop).setOnClickListener {
            stop()
            show(getString(R.string.stopping))
        }
        // Not through another app's window drawn on top.
        v.findViewById<Button>(R.id.yes).apply { filterTouchesWhenObscured = true }.setOnClickListener { answer?.complete(true) }
        v.findViewById<Button>(R.id.no).setOnClickListener { answer?.complete(false) }
        val p = WindowManager.LayoutParams(
            WindowManager.LayoutParams.WRAP_CONTENT, WindowManager.LayoutParams.WRAP_CONTENT, WindowManager.LayoutParams.TYPE_ACCESSIBILITY_OVERLAY,
            WindowManager.LayoutParams.FLAG_NOT_FOCUSABLE or WindowManager.LayoutParams.FLAG_NOT_TOUCH_MODAL, PixelFormat.TRANSLUCENT,
        )
        p.gravity = Gravity.END or Gravity.CENTER_VERTICAL
        p.title = getString(R.string.app_name)
        getSystemService(WindowManager::class.java).addView(v, p)
        bar = v
        show("")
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
            set(R.id.stop, agent != null)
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

    override fun ask(step: String): Boolean {
        val f = CompletableFuture<Boolean>()
        answer = f
        main.post { show(getString(R.string.ask, step)) }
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
