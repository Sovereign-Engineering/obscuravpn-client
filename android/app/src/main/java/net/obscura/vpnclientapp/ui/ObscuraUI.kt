package net.obscura.vpnclientapp.ui

import android.content.Context
import android.net.Uri
import android.os.SystemClock
import android.util.AttributeSet
import android.widget.FrameLayout
import androidx.core.graphics.Insets
import androidx.core.view.ViewCompat
import androidx.core.view.WindowInsetsCompat
import androidx.lifecycle.Lifecycle
import androidx.lifecycle.lifecycleScope
import androidx.lifecycle.repeatOnLifecycle
import androidx.lifecycle.withStarted
import com.google.android.material.bottomnavigation.BottomNavigationView
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.Job
import kotlinx.coroutines.launch
import net.obscura.lib.util.Logger
import net.obscura.vpnclientapp.R
import net.obscura.vpnclientapp.activities.MainActivity
import net.obscura.vpnclientapp.client.ErrorCodeException
import net.obscura.vpnclientapp.client.ManagerCmdOk
import net.obscura.vpnclientapp.client.jsonConfig
import net.obscura.vpnclientapp.services.IObscuraVpnService
import net.obscura.vpnclientapp.services.PATH_REQUEST_VPN_START
import net.obscura.vpnclientapp.ui.bridge.WebCmdArgs

private val log = Logger(ObscuraUI::class)

private const val RENDER_PROCESS_CRASH_LOOP_INTERVAL_MS = 30_000L

private fun viewFromId(id: Int) =
    when (id) {
        R.id.nav_connection -> OsStatus.NavigationView.Connection
        R.id.nav_location -> OsStatus.NavigationView.Location
        R.id.nav_account -> OsStatus.NavigationView.Account
        R.id.nav_settings -> OsStatus.NavigationView.Settings
        R.id.nav_about -> OsStatus.NavigationView.About
        else -> {
            log.error("unrecognized view id: $id")
            null
        }
    }

private fun idFromView(view: OsStatus.NavigationView) =
    when (view) {
        OsStatus.NavigationView.Connection -> R.id.nav_connection
        OsStatus.NavigationView.Location -> R.id.nav_location
        OsStatus.NavigationView.Account -> R.id.nav_account
        OsStatus.NavigationView.Settings -> R.id.nav_settings
        OsStatus.NavigationView.About,
        OsStatus.NavigationView.Help -> R.id.nav_about
        else -> {
            log.warn("view has no id: $view")
            null
        }
    }

class ObscuraUI @JvmOverloads constructor(context: Context, attrs: AttributeSet? = null) : FrameLayout(context, attrs) {
    private var purchaseTokenUploader: Job? = null
    private lateinit var osStatusManager: OsStatusManager
    private var vpnStatusObserver: Job? = null

    val canGoBack
        get() = bottomNavigation.selectedItemId != R.id.nav_connection

    private lateinit var webViewContainer: FrameLayout
    private lateinit var bottomNavigation: BottomNavigationView
    private var loggedIn: Boolean = false

    private var webView: ObscuraWebView? = null
    private var webViewCreator: Job? = null
    private var lastRenderProcessCrashMs: Long? = null

    private fun setLoggedIn(loggedIn: Boolean) {
        this.bottomNavigation.visibility = if (loggedIn) VISIBLE else GONE
        this.loggedIn = loggedIn
    }

    override fun onFinishInflate() {
        super.onFinishInflate()

        this.webViewContainer = this.findViewById(R.id.web_view_container)
        this.bottomNavigation = this.findViewById(R.id.nav_view)
        this.bottomNavigation.visibility = GONE

        // TODO: Synchronize padding with IME animation
        // https://linear.app/soveng/issue/OBS-3233/android-ime-animation-jank
        ViewCompat.setOnApplyWindowInsetsListener(this.webViewContainer) { view, windowInsets ->
            val insetsMask = WindowInsetsCompat.Type.displayCutout().or(WindowInsetsCompat.Type.systemBars())
            val insets = windowInsets.getInsets(insetsMask)
            val imeMask = WindowInsetsCompat.Type.ime()
            val bottom =
                if (windowInsets.isVisible(imeMask)) {
                    // Injecting this would cause a slight resize of the web UI
                    Pair(windowInsets.getInsets(imeMask).bottom, 0)
                } else if (!this.loggedIn) {
                    Pair(0, insets.bottom)
                } else {
                    Pair(0, 0)
                }
            view.setPadding(0, 0, 0, bottom.first)
            this.webView?.injectInsets(Insets.of(insets.left, insets.top, insets.right, bottom.second))
            WindowInsetsCompat.CONSUMED
        }
        ViewCompat.setOnApplyWindowInsetsListener(this.bottomNavigation) { view, windowInsets ->
            // Hide bottom nav when IME is visible
            // https://github.com/software-mansion/react-native-screens/issues/3647
            val showBottomNav = this.loggedIn && !windowInsets.isVisible(WindowInsetsCompat.Type.ime())
            view.visibility = if (showBottomNav) VISIBLE else GONE
            val systemBars = windowInsets.getInsets(WindowInsetsCompat.Type.systemBars())
            view.setPadding(systemBars.left, 0, systemBars.right, systemBars.bottom)
            WindowInsetsCompat.CONSUMED
        }
    }

    fun onCreate(
        isFreshLaunch: Boolean,
        binder: IObscuraVpnService,
        mainActivity: MainActivity,
        osStatusManager: OsStatusManager,
    ) {
        onDestroy()

        this.purchaseTokenUploader =
            mainActivity.lifecycleScope.launch(Dispatchers.Default) {
                mainActivity.repeatOnLifecycle(Lifecycle.State.RESUMED) {
                    log.debug("running purchase token uploader")
                    val purchaseTokens = mainActivity.billingFacade.fetchPurchaseTokens()
                    if (purchaseTokens != null) {
                        for (purchaseToken in purchaseTokens) {
                            try {
                                uploadPurchaseToken(binder, purchaseToken, null)
                            } catch (_: ErrorCodeException) {
                                // This is already logged internally
                            }
                        }
                    }
                }
            }

        this.osStatusManager = osStatusManager

        val vpnStatusObserver =
            VpnStatusObserver(
                binder,
                object : VpnStatusObserver.Callback {
                    private var isAutoConnectEligible = isFreshLaunch

                    override suspend fun onStatusChanged(status: ManagerCmdOk.GetStatus) {
                        osStatusManager.update {
                            this.vpnStatus =
                                when (status.vpnStatus) {
                                    is ManagerCmdOk.GetStatus.VpnStatus.Connected -> OsStatus.OsVpnStatus.Connected
                                    is ManagerCmdOk.GetStatus.VpnStatus.Connecting -> OsStatus.OsVpnStatus.Connecting
                                    is ManagerCmdOk.GetStatus.VpnStatus.Disconnected ->
                                        OsStatus.OsVpnStatus.Disconnected
                                }
                        }
                        this@ObscuraUI.setLoggedIn(status.accountId != null && !status.inNewAccountFlow)
                        val shouldAutoConnect =
                            this.isAutoConnectEligible &&
                                status.autoConnect &&
                                status.vpnStatus is ManagerCmdOk.GetStatus.VpnStatus.Disconnected
                        this.isAutoConnectEligible = false
                        if (shouldAutoConnect) {
                            mainActivity.vpnPermissionRequestManager
                                .requestVpnStart(null)
                                .onSuccess { log.info("auto-connected VPN") }
                                .onFailure { log.error("failed to auto-connect VPN: ${it.message}", tr = it) }
                        }
                    }
                },
            )
        this.vpnStatusObserver =
            mainActivity.lifecycleScope.launch {
                mainActivity.repeatOnLifecycle(Lifecycle.State.STARTED) { vpnStatusObserver.observe() }
            }

        this.bottomNavigation.setOnItemSelectedListener {
            log.debug("selected $it")
            osStatusManager.update { this.navigationView = viewFromId(it.itemId) }
            true
        }
        if (this.bottomNavigation.selectedItemId != R.id.nav_connection) {
            val view = viewFromId(this.bottomNavigation.selectedItemId)
            osStatusManager.update { this.navigationView = view }
        }
        this.createWebView(WebCmdArgs(context, binder, mainActivity, osStatusManager, this))
    }

    private fun createWebView(args: WebCmdArgs) {
        // A new `WebView` starts a render process. Android stops the render process of a hidden `WebView` to release
        // memory, so wait until the activity is visible.
        this.webViewCreator =
            args.mainActivity.lifecycleScope.launch {
                args.mainActivity.withStarted {
                    this@ObscuraUI.webView =
                        ObscuraWebView(args).also {
                            this@ObscuraUI.webViewContainer.addView(
                                it,
                                LayoutParams(LayoutParams.MATCH_PARENT, LayoutParams.MATCH_PARENT),
                            )
                        }
                }
            }
    }

    private fun destroyWebView() {
        this.webViewCreator?.cancel(CancellationException("WebView destroyed"))
        webViewContainer.removeAllViews()

        this.webView?.bridge?.cancel()
        this.webView?.destroy()
        this.webView = null
    }

    fun onRenderProcessGone(args: WebCmdArgs, didCrash: Boolean) {
        // A `WebView` without a render process cannot be used again.
        this.destroyWebView()
        // Android can stop the render process again and again when memory is low. Only a crash can be a crash loop.
        if (didCrash) {
            val now = SystemClock.elapsedRealtime()
            val previous = this.lastRenderProcessCrashMs
            this.lastRenderProcessCrashMs = now
            if (previous != null && now - previous < RENDER_PROCESS_CRASH_LOOP_INTERVAL_MS) {
                log.error("render process crashed again, finishing activity")
                // `OsStatusManager` keeps the selected view after the activity is finished, but a new activity starts
                // on the Connection tab.
                if (this.canGoBack) this.goBack()
                args.mainActivity.finish()
                return
            }
        }
        this.createWebView(args)
    }

    fun onResume() {
        webView?.onResume()
    }

    fun onPause() {
        webView?.onPause()
    }

    fun onDestroy() {
        this.purchaseTokenUploader?.cancel(CancellationException("UI destroyed"))
        this.vpnStatusObserver?.cancel(CancellationException("UI destroyed"))

        bottomNavigation.visibility = GONE
        this.destroyWebView()
    }

    override fun invalidate() {
        super.invalidate()

        this.webView?.invalidate()
    }

    fun goBack() {
        bottomNavigation.selectedItemId = R.id.nav_connection
    }

    fun setNavigationView(view: OsStatus.NavigationView) {
        val id = idFromView(view)
        if (id != null) {
            this.bottomNavigation.selectedItemId = id
        } else {
            this.osStatusManager.update { this.navigationView = view }
        }
    }

    fun handleObscuraUri(mainActivity: MainActivity, uri: Uri, deepLinkOrigin: DeepLinkOrigin) {
        log.debug("handling deep link $uri (origin: $deepLinkOrigin)")
        try {
            // Only in-app launches (our own notification PendingIntents or senders holding our
            // signature-level permission) may trigger privileged actions or views. Anything else
            // arriving over the exported VIEW filter is limited to navigation-only paths; see
            // NAVIGATION_ONLY_DEEP_LINKS for the allowlist rationale.
            val isPrivilegedOrigin = deepLinkOrigin == DeepLinkOrigin.Internal
            when (val path = uri.path!!.drop(1)) {
                PATH_REQUEST_VPN_START -> {
                    if (!isPrivilegedOrigin) {
                        log.warn("ignoring unprivileged deep link $uri")
                        return
                    }
                    this.bottomNavigation.selectedItemId = R.id.nav_connection
                    mainActivity.lifecycleScope.launch {
                        mainActivity.vpnPermissionRequestManager.requestVpnStart(null).onFailure {
                            log.error("failed to request VPN start: ${it.message}")
                        }
                    }
                }
                else -> {
                    val navigationView =
                        jsonConfig.decodeFromString<OsStatus.NavigationView>("\"$path\"")
                    if (navigationView !in NAVIGATION_ONLY_DEEP_LINKS) {
                        log.warn("ignoring deep link to privileged view $navigationView")
                        return
                    }
                    this.setNavigationView(navigationView)
                }
            }
        } catch (e: Throwable) {
            log.error("invalid deep link $uri: ${e.message}", tr = e)
        }
    }

    private companion object {
        /**
         * Views an external deep link may navigate to. This excludes [OsStatus.NavigationView.Developer]:
         * while it currently only exposes diagnostics, a diagnostics surface is privileged by
         * policy (it can leak account/network details), so a developer page deep link must not be
         * triggerable from outside the app. All remaining views are plain navigation.
         */
        val NAVIGATION_ONLY_DEEP_LINKS: Set<OsStatus.NavigationView> =
            OsStatus.NavigationView.entries.filterNot { it == OsStatus.NavigationView.Developer }.toSet()
    }
}
