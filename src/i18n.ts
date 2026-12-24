// Frontend locale: Settings stores auto / en / zh / ru. Metric row labels from
// Rust stay English in config.layout (stars, pins, Customize keys); only
// the painted text switches.

export type LocalePref = "auto" | "en" | "zh" | "ru";
export type Locale = "en" | "zh" | "ru";

type Dict = Record<string, string>;

const en: Dict = {
  "settings.sub2api": "Sub2API sites",
  "settings.sub2apiNote": "Add Sub2API sites and keys without a remote check. Keys stay on this PC (%APPDATA%\\Pane\\sub2api.json) and are sent only to that site's /v1/usage. Shared wallets and subscriptions are shown separately for each key.",
  "settings.sub2apiFamily": "Show Sub2API cards",
  "settings.minimaxAccountRemove": "Remove",
  "settings.minimaxAccountNameTip": "Account name — edit it and press Enter to rename",
  "footer.minimaxAccountAdded": "{name} added",
  "footer.minimaxAccountRemoved": "{name} removed",
  "footer.minimaxAccountFailed": "MiniMax account: {err}",
  "settings.siteInvalidUrl": "Invalid site URL",
  "footer.sub2apiFailed": "Sub2API: {err}",
  "metric.primaryQuota": "Current primary metric",
  "metric.totalQuota": "Total quota",
  "metric.remainingAmount": "Remaining amount",
  "metric.type": "Type",
  "metric.status": "Status",
  "metric.subscription": "Subscription",
  "metric.todayRequests": "Today's requests (key)",
  "metric.todayTokens": "Today's tokens (key)",
  "metric.todayActualCost": "Today's actual cost (key)",
  "metric.totalRequests": "Total requests (key)",
  "metric.totalTokens": "Total tokens (key)",
  "metric.totalActualCost": "Total actual cost (key)",
  "detail.unknown": "Unknown",
  "detail.expired": "Expired",
  "detail.exhausted": "Quota exhausted",
  "detail.disabled": "Disabled",
  "detail.overdue": "Overdue",
  "detail.wallet": "Wallet",
  "detail.keyQuota": "Key quota",
  "detail.subscription": "Subscription",
  "detail.unknownType": "Unknown type",
  "sidebar.theme": "Light / dark mode",
  "sidebar.themeToDark": "Switch to dark mode",
  "sidebar.seasonOff": "Turn off Halloween theme",
  "sidebar.seasonOn": "Turn on Halloween theme",
  "sidebar.christmasOff": "Turn off Christmas theme",
  "sidebar.christmasOn": "Turn on Christmas theme",
  "sidebar.themeToLight": "Switch to light mode",
  "sidebar.refresh": "Refresh now",
  "sidebar.customize": "Customize",
  "sidebar.settings": "Settings",
  "settings.widgetMode": "Widget mode",
  "settings.widgetModeTip": "Keep Pane pinned on screen as a movable, collapsible widget — it stays visible instead of auto-hiding.",
  "widget.barTitle": "Pane widget bar",
  "widget.collapse": "Collapse to bar",
  "widget.expand": "Expand",
  "widget.minimize": "Minimize to tray",
  "widget.lock": "Lock widget position",
  "widget.unlock": "Unlock widget position",
  "sidebar.cards": "Card navigation",

  "footer.starting": "Starting…",
  "footer.refreshing": "Refreshing…",
  "footer.updated": "Updated {time}",
  "footer.refreshFailed": "Refresh failed: {err}",
  "footer.keySaved": "{name} key saved",
  "footer.keySaveFailed": "Could not save key: {err}",
  "footer.shortcutSaved": "Shortcut saved",
  "footer.shortcutCleared": "Shortcut cleared",
  "footer.proxySaved": "Proxy saved — takes effect after restart",
  "footer.autostartFailed": "Autostart failed: {err}",
  "footer.copied": "Copied to clipboard",
  "footer.shareFailed": "Share failed: {err}",
  "footer.updateFailed": "Update failed: {err}",
  "footer.updateCheckFailed": "Update check failed: {err}",
  "footer.openLinkFailed": "Could not open link: {err}",
  "footer.twoStars": "Up to 2 stars per provider",
  "footer.redeeming": "Redeeming reset credit…",
  "footer.redeemFailed": "Redeem failed: {err}",
  "footer.configSaveFailed": "Settings were not saved and may be lost after restart: {err}",
  "footer.traySyncFailed": "Tray display could not update; it will retry: {err}",
  "footer.onenewapiSaved": "Site saved",
  "footer.onenewapiDeleted": "Site deleted",
  "footer.onenewapiFailed": "One/New API: {err}",
  "footer.onenewapiNotCompatible": "This is not a OneAPI / NewAPI compatible site",
  "footer.onenewapiDuplicate": "That site is already registered",
  "footer.onenewapiProbeFailed": "Could not verify this site: {err}",
  "footer.onenewapiKeySaved": "Key saved",

  "update.check": "Checking for updates…",
  "update.checkRetry": "↻ Retry check",
  "update.to": "⬆ Update to v{version}",
  "update.installing": "Installing…",
  "update.retry": "⬆ Update to v{version} — retry",

  "settings.done": "← Done",
  "settings.title": "Settings",
  "settings.general": "General",
  "settings.language": "Language",
  "settings.langAuto": "Auto",
  "settings.langEn": "English",
  "settings.langZh": "中文",
  "settings.langRu": "Русский",
  "settings.refreshEvery": "Refresh every",
  "settings.min": "min",
  "settings.startWithWindows": "Start with Windows",
  "settings.pacing": "Always show pacing",
  "settings.trayShows": "Tray icon shows",
  "settings.pinAuto": "Auto (first live metric)",
  "settings.pinOption": "{name} — {label}",
  "settings.timeFormat": "Time format",
  "settings.timeAuto": "Auto",
  "settings.time12": "12-hour",
  "settings.time24": "24-hour",
  "settings.appearance": "Appearance",
  "settings.appearSystem": "System",
  "settings.appearLight": "Light",
  "settings.appearDark": "Dark",
  "settings.compact": "Compact layout",
  "settings.minimal": "Minimal view",
  "settings.minimalTip":
    "One starred (or first) meter per card — hide extra rows, links, and share",
  "settings.glass": "Liquid glass effects",
  "settings.glassTip":
    "Turn off on slower PCs — replaces the glass refraction with a simple solid look",
  "settings.reduceAnim": "Reduce animations",
  "settings.reduceAnimTip":
    "Skip card entrance motion and the day/night wipe. Windows' own 'Animation effects' setting is still respected.",
  "settings.seasonal": "Seasonal themes",
  "settings.snowfall": "Snowfall",
  "settings.snowfallTip": "Show falling snow in the Christmas theme. Turn off to keep the colors and decorations. Reduced motion always takes priority.",
  "settings.seasonalTip":
    "Halloween (Oct 20 – Nov 7) and Christmas (Dec 15 – Jan 2). Turn off to keep the normal look.",
  "settings.showSpend": "Show Total Spend card",
  "settings.shortcut": "Global shortcut",
  "settings.shortcutPh": "e.g. Ctrl+Shift+U",

  "settings.notifications": "Notifications",
  "settings.notifyNote":
    "Windows toasts when a weekly or monthly window resets, or when a quota worsens — once per metric per reset period.",
  "settings.notifyReset": "Weekly limit reset (window back to 100%)",
  "settings.notifyAlmost": "Almost out (<10% left)",
  "settings.notifyClose": "Cutting it close",
  "settings.notifyRunout": "Will run out",

  "settings.network": "Network",
  "settings.useProxy": "Use proxy",
  "settings.proxyUrl": "Proxy URL",
  "settings.networkNote":
    "When enabled, the proxy handles external provider requests and app update checks and downloads; loopback requests bypass it. Restart the app after changes. Local usage API: http://127.0.0.1:6736/v1/usage",

  "settings.apiKeys": "API keys",
  "settings.apiKeysNote":
    "Stored only on this PC (%APPDATA%\\Pane). Leave empty and save to remove.",
  "settings.save": "Save",
  "settings.keyPlaceholder": "API key",
  "settings.keyPhMinimax": "API key — save one for each extra plan",
  "settings.keyPhMoonshot": "sk-… (platform.kimi.ai key)",
  "settings.keyPhKimi": "Kimi For Coding plan key (if you don't use kimi login)",
  "settings.keyPhCodebuff": "API key (auto-detected from CLI)",
  "settings.keyPhKilo": "API key (auto-detected from CLI)",
  "settings.keyPhAihubmix": "sk-… (auto-detected from OpenCode)",
  "settings.keyPhQwen": "sk-sp-… (auto-detected from env)",

  "settings.codexDirs": "Codex session folders",
  "settings.codexDirsNote":
    "Include Codex sessions from other machines. Sync or copy their ~/.codex folder (or its sessions folder) to this PC with OneDrive, Syncthing or scp, then add the folder here. Pane only reads it, and counts each session once.",
  "settings.codexDirsAdd": "Add",
  "settings.codexDirsAdded": "Folder added",
  "settings.codexDirsRemoved": "Folder removed",
  "settings.codexDirsDup": "Folder already added",
  "settings.codexDirsMax": "Up to 10 folders",
  "settings.codexDirRemove": "Remove",

  "settings.advanced": "Advanced",
  "settings.advancedNote":
    "Restores every preference to its default and re-detects installed tools. API keys and your usage history stay. Proxy changes still need a restart.",
  "settings.resetAll": "Reset all settings",
  "settings.changelog": "What's new · Changelog",
  "settings.website": "Website",
  "settings.github": "GitHub",
  "settings.customizeHint":
    "Providers, row order, and tray-strip stars live in Customize (☰ in the sidebar). Star up to 2 metrics per provider there to show them as tray icons.",

  "settings.resetTitle": "Reset all settings?",
  "settings.resetBody":
    "Theme, density, notifications, shortcut, proxy, pacing, tray stars, and card layouts go back to defaults. Installed tools are re-detected. API keys and usage history stay. A proxy change still needs a restart.",
  "settings.resetConfirm": "Reset all",

  "settings.onenewapi": "One/New API sites",
  "settings.onenewapiNote":
    "Register OneAPI / NewAPI compatible sites. Keys stay on this PC (%APPDATA%\\Pane\\onenewapi.json) and are sent only to that site. Empty sites stay here; cards appear after you add a key.",
  "settings.onenewapiFamily": "Show One/New API cards",
  "settings.onenewapiFamilyTip":
    "Turns off every key card at once. Per-key switches in Customize stay.",
  "settings.onenewapiAdd": "Add site",
  "settings.onenewapiNamePh": "Name (optional)",
  "settings.onenewapiUrlPh": "https://host or http://host",
  "settings.onenewapiUrlRequired": "Base URL is required",
  "settings.onenewapiEdit": "Edit",
  "settings.onenewapiDelete": "Delete",
  "settings.onenewapiNoKeys": "No keys yet",
  "settings.onenewapiDeleteTitle": "Delete this site?",
  "settings.onenewapiDeleteBody": "This removes the site and {n} API key(s). This cannot be undone.",
  "settings.onenewapiDeleteConfirm": "Delete site",
  "settings.onenewapiMigrateTitle": "Redirect this site's keys?",
  "settings.onenewapiMigrateBody":
    "{n} API key(s) will be sent to the new origin. Last-good quota for those cards will be dropped.",
  "settings.onenewapiMigrateConfirm": "Redirect keys",
  "settings.onenewapiAddKey": "Add key",
  "settings.onenewapiKeyLabelPh": "Label (optional)",
  "settings.onenewapiKeySecretPh": "API key",
  "settings.onenewapiSaveKey": "Save key",
  "settings.onenewapiDeleteKey": "Delete key",
  "settings.onenewapiKeyKeepHint": "Leave empty to keep the current key",

  "dialog.cancel": "Cancel",
  "dialog.gotIt": "Got it",
  "dialog.changelog": "Changelog",
  "dialog.whatsNew": "What's new in v{version}",

  "star.title": "Enjoying Pane?",
  "star.body": "If Pane saves you time, a star on GitHub helps this open-source project get found. It takes two seconds.",
  "star.go": "Star on GitHub",
  "star.later": "Maybe later",
  "star.never": "Don't ask again",

  "card.notConnected": "Not connected",
  "card.minimaxRefresh": "Waiting for MiniMax Code to refresh its sign-in.",
  "card.minimaxLastKnown": "Last updated {when}. These values will refresh when MiniMax Code renews its sign-in.",
  "card.outdated": "⚠ Outdated",
  "card.showMore": "Show more",
  "card.showLess": "Show less",
  "card.share": "Copy card as image",
  "card.drag": "Drag to reorder",
  "card.notStarted": "Not started",
  "card.notStartedTip": "Sessions start after you send your first message.",
  "card.resetsSoon": "Resets soon",
  "card.resetsIn": "Resets in {time}",
  "card.resetsAt": "Resets {when}",
  "card.expires": "Expires {when}",
  "card.expiresSoon": "Expires soon",
  "card.expiresIn": "Expires in {time}",
  "card.expired": "Expired",
  "card.expiredAt": "Expired {when}",
  "card.available": "Available",
  "card.nAvailable": "{n} available",
  "card.creditDying": "This credit expires in {time} — use it or lose it.",
  "card.pctUsed": "{n}% used",
  "card.pctLeft": "{n}% left",
  "card.pctOfPool": "{n}% of the pool",
  "card.noData": "No data",
  "card.tokens": "{n} tokens",
  "card.tokensEst": "{cost} · {n} tokens · estimated",
  "card.tokensPlain": "{cost} · {n} tokens",

  "pace.limitReached": "Limit reached",
  "pace.limitReachedTitle": "Limit reached",
  "pace.limitAt": "Limit {when}",
  "pace.limitIn": "Limit in {time}",
  "pace.overReset": "~{n}% over limit at reset",
  "pace.fullReset": "~100% used at reset",
  "pace.spare": "~{n}% spare",
  "pace.usedReset": "~{n}% used at reset",
  "pace.leftReset": "~{n}% left at reset",

  "time.today": "today at {time}",
  "time.tomorrow": "tomorrow at {time}",
  "time.dateAt": "{date} at {time}",
  "time.daysHours": "{d}d {h}h",
  "time.hoursMins": "{h}h {m}m",
  "time.mins": "{m}m",

  "stale.lastFailed": "The last refresh failed",
  "stale.reloginDefault":
    "add the API key again in Settings (or sign in with the tool once)",
  "stale.fixRetry": "Pane keeps retrying automatically — nothing to do unless this persists.",
  "stale.fixDone": "Pane recovers automatically once that's done.",
  "stale.fixRelogin": "Fix: {how} — Pane picks it up on the next refresh.",
  "stale.fix429":
    "The vendor is rate-limiting; Pane waits exactly as long as it asked, then retries by itself.",
  "stale.fix5xx":
    "The vendor's API is having trouble; Pane retries automatically until it recovers.",
  "stale.fixNet":
    "Pane couldn't reach the vendor — check your internet connection (or the proxy in Settings).",
  "stale.tail": "Showing the last good data meanwhile.",
  "stale.relogin.claude": "run `claude` in a terminal and sign in",
  "stale.relogin.codex": "run `codex login` in a terminal",
  "stale.relogin.grok": "run `grok` in a terminal and sign in, or open Grok Build and sign in",
  "stale.relogin.copilot": "run `gh auth login` in a terminal",
  "stale.relogin.devin": "run `devin` in a terminal and sign in",
  "stale.relogin.droid": "run `droid` in a terminal and sign in",
  "stale.relogin.opencode": "run `opencode auth login` in a terminal",
  "stale.relogin.antigravity": "open Antigravity and sign in again",
  "stale.relogin.ollama": "make sure Ollama is running",
  "stale.relogin.hermes":
    "open the Hermes desktop app once so it writes its local ledger",
  "stale.relogin.kimi": "run `kimi login` in a terminal",

  "unpriced.tip":
    "{n} requests ran on models with no public pricing ({models}). Their tokens are included, but they can't be turned into dollars — so the real cost is a little higher than shown.",

  "spend.title": "Total Spend",
  "spend.scanning": "Scanning session logs…",
  "spend.emptyFirst":
    "No spend data yet — appears once Claude Code, Codex, or another CLI logs some usage on this PC.",
  "spend.emptyPeriod": "No spend in this period.",
  "spend.emptyPeriodTip": "No spend recorded in this period.",
  "spend.info":
    "Fed by: {names}. All figures are local estimates from each tool's own logs.",
  "spend.clickTip":
    "{exact} — computed locally from session logs. Click to show {next}.",
  "spend.today": "Today",
  "spend.yesterday": "Yesterday",
  "spend.days30": "30 Days",
  "spend.last30": "Last 30 Days",
  "spend.trend": "Usage Trend",
  "spend.trendTip":
    "Last 30 days ({from} – {to}) · peak {tokens} tokens on {peak} · from local logs",
  "spend.others": "Others",
  "spend.underEach": "Under ${limit} each:",
  "spend.metric.cost": "dollars",
  "spend.metric.mtok": "cost per MTok",
  "spend.metric.tokens": "tokens",
  "spend.centerTokens": "tokens",
  "spend.noUsage": "No usage",
  "spend.of30": "{n}% of the last 30 days",
  "spend.noModelData": "No model data for this period.",

  "metric.session": "Session",
  "metric.weekly": "Weekly",
  "metric.monthly": "Monthly",
  "metric.coreSession": "Core session",
  "metric.coreMonthly": "Core monthly",
  "metric.daily": "Daily",
  "metric.fiveHours": "5 Hours",
  "metric.plan": "Plan",
  "detail.keyNotAccepted": "Key not accepted",
  "detail.cantRefresh": "Can't refresh",
  "metric.video": "Video",
  "metric.usage": "Usage",
  "metric.credits": "Credits",
  "metric.creditsUsed": "Credits used",
  "metric.planCredits": "Plan Credits",
  "metric.planTier": "Plan tier",
  "metric.wallet": "Wallet",
  "metric.api": "API",
  "metric.balance": "Balance",
  "metric.vouchers": "Vouchers",
  "metric.cash": "Cash",
  "metric.limit": "Limit",
  "metric.used": "Used",
  "metric.onDemand": "On-demand",
  "metric.firstPartyModels": "First-party Models",
  "metric.usedBy": "Used by",
  "metric.grokBot": "Grok Bot",
  "metric.otherModels": "Other Models",
  "metric.totalUsage": "Total usage",
  "metric.bonus": "Bonus",
  "metric.extraUsage": "Extra usage",
  "metric.extraCredits": "Extra credits",
  "metric.rateLimitResets": "Rate Limit Resets",
  "metric.extraBalance": "Extra balance",
  "metric.kiloPass": "Kilo Pass",
  "metric.reqToday": "Requests today",
  "metric.reqMonth": "Requests this month",
  "metric.reqCycle": "Requests this cycle",
  "metric.lastUsed": "Last used",
  "metric.recentModels": "Recent models",
  "metric.via": "Via",
  "metric.sessions": "Sessions",
  "metric.expiry": "Expiry",
  "metric.modelWeekly": "{model} weekly",

  "link.Status": "Status",
  "link.Dashboard": "Dashboard",
  "link.API balance": "API balance",
  "link.Usage": "Usage",
  "link.Credits": "Credits",
  "link.Platform": "Platform",
  "link.Activity": "Activity",
  "link.API Keys": "API Keys",
  "link.BigModel Keys": "BigModel Keys",
  "link.Console": "Console",
  "link.Coding Plan": "Coding Plan",
  "link.Library": "Library",
  "link.Site": "Site",
  "link.Quota": "Quota",
  "link.API": "API",

  "welcome.title": "Welcome 👋",
  "welcome.body":
    "You're set up with the AI tools found on this PC. Arrange cards, star tray metrics, and hide rows in Customize.",
  "welcome.open": "Open Customize",
  "welcome.dismiss": "Dismiss",

  "customize.done": "← Done",
  "customize.starred": "{n} starred · drag ⠿ to reorder",
  "customize.resetAll": "↺ Reset all",
  "customize.resetAllTip":
    "Restore all cards' default layouts — does not touch your usage limits",
  "customize.resetLayout": "Reset layout",
  "customize.resetLayoutTip":
    "Restore this card's default layout — does not touch your usage limits",
  "customize.enable": "Enable provider",
  "customize.expand": "Expand",
  "customize.collapse": "Collapse",
  "customize.dragRows": "Drag to reorder",
  "customize.dragProviders": "Drag to reorder providers",
  "customize.star": "Star for tray strip (max 2)",
  "customize.onDemand": "On Demand — behind the card's caret",
  "customize.noData": "No data yet — refresh with this provider enabled first.",
  "customize.resetTitle": "Reset all layouts?",
  "customize.resetBody":
    "Order, stars, and hidden rows go back to defaults, and installed AI tools are re-detected. Your usage limits are not affected.",
  "customize.resetConfirm": "Reset all",

  "resets.expiringSoon": "Expiring soon",
  "resets.use": "Use",
  "resets.nothingToResetTip": "Nothing to reset right now",
  "resets.confirmTitle": "Use this reset?",
  "resets.confirmBody": "Immediately reset your usage limits. This can't be undone.",
  "resets.reset": "Reset",
  "resets.cancel": "Cancel",
  "resets.resetting": "Resetting your usage…",
  "resets.claimed": "Reset claimed. Enjoy!",
  "resets.noNeed": "Your usage doesn't need a reset yet",
  "resets.gone": "That reset is no longer available",
  "resets.failed": "Couldn't reset usage. Please try again.",
  "resets.none": "You have no rate limit resets",
  "resets.expiryUnknown": "Expiry times unavailable",
  "metric.weeklyCapacity": "Weekly capacity",
  "metric.cloudCredits": "Cloud credits",
  "cap.thisWeek": "This week",
  "cap.observedSoFar": "Observed so far",
  "cap.estAt100": "Estimated at 100%",
  "cap.pastWeeks": "Past weeks",
  "cap.observed": "Observed",
  "cap.finalizing": "finalizing",
  "cap.incompletePeak": "Incomplete (peak {n}%)",
  "cap.avg": "Average of observed weeks",
  "cap.footnote": "API-equivalent value from this PC's logs — not what you pay. Usage on other devices isn't counted.",
  "cap.valueEst": "≈ {cost} · {n} tokens",
  "cap.valueObserved": "{cost} · {n} tokens",
  "cap.valueSoFar": "{cost} · {n} so far",
  "cap.collecting": "collecting…",

  "share.tagline": "Monitor Your AI Subscriptions with Pane",
  "tray.left": "{label}: {n}% left",

  "detail.unlimited": "Unlimited",
  "detail.moneyOfLeft": "{a} of {b} left",
  "detail.moneyOfLeftCredits": "{a} of {b} left · {n} credits",
  "detail.moneyLeftOf": "{a} left of {b}",
  "detail.moneyOfUsed": "{a} of {b} used",
  "detail.moneyOfLimit": "{a} of {b} limit",
  "detail.moneyOf": "{a} of {b}",
  "detail.moneyCredits": "{a} · {n} credits",
  "detail.countCreditsUsed": "{a} of {b} credits used",
  "detail.countOfLeft": "{a} of {b} left",
  "detail.countOfUsed": "{a} of {b} used",
};

const zh: Dict = {
  "settings.sub2api": "Sub2API 站点",
  "settings.sub2apiNote": "添加 Sub2API 站点和密钥，无需远程验证。密钥只保存在本机（%APPDATA%\\Pane\\sub2api.json），仅发送至对应站点的 /v1/usage。共享钱包和订阅按 Key 分别展示，不汇总。",
  "settings.sub2apiFamily": "显示 Sub2API 卡片",
  "settings.minimaxAccountRemove": "移除",
  "settings.minimaxAccountNameTip": "账号名称 — 修改后按回车重命名",
  "footer.minimaxAccountAdded": "已添加 {name}",
  "footer.minimaxAccountRemoved": "已移除 {name}",
  "footer.minimaxAccountFailed": "MiniMax 账号：{err}",
  "settings.siteInvalidUrl": "站点地址格式无效",
  "footer.sub2apiFailed": "Sub2API：{err}",
  "metric.primaryQuota": "当前主指标",
  "metric.totalQuota": "总额度",
  "metric.remainingAmount": "剩余金额",
  "metric.type": "类型",
  "metric.status": "状态",
  "metric.subscription": "订阅",
  "metric.todayRequests": "今日请求数（Key）",
  "metric.todayTokens": "今日 Token 数（Key）",
  "metric.todayActualCost": "今日实际费用（Key）",
  "metric.totalRequests": "累计请求数（Key）",
  "metric.totalTokens": "累计 Token 数（Key）",
  "metric.totalActualCost": "累计实际费用（Key）",
  "detail.unknown": "未知",
  "detail.expired": "已过期",
  "detail.exhausted": "额度已耗尽",
  "detail.disabled": "已禁用",
  "detail.overdue": "欠费",
  "detail.wallet": "钱包",
  "detail.keyQuota": "Key 限额",
  "detail.subscription": "订阅",
  "detail.unknownType": "类型未知",
  "sidebar.theme": "浅色 / 深色模式",
  "sidebar.themeToDark": "切换到深色模式",
  "sidebar.seasonOff": "关闭万圣节主题",
  "sidebar.seasonOn": "开启万圣节主题",
  "sidebar.christmasOff": "关闭圣诞主题",
  "sidebar.christmasOn": "开启圣诞主题",
  "sidebar.themeToLight": "切换到浅色模式",

  "sidebar.refresh": "立即刷新",
  "sidebar.customize": "自定义",
  "sidebar.settings": "设置",
  "settings.widgetMode": "小组件模式",
  "settings.widgetModeTip": "让 Pane 作为可移动、可折叠的小组件固定在屏幕上——保持可见，不再自动隐藏。",
  "widget.barTitle": "Pane 小组件栏",
  "widget.collapse": "折叠成细条",
  "widget.expand": "展开",
  "widget.minimize": "最小化到托盘",
  "widget.lock": "锁定小组件位置",
  "widget.unlock": "解锁小组件位置",
  "sidebar.cards": "卡片导航",

  "footer.starting": "正在启动…",
  "footer.refreshing": "正在刷新…",
  "footer.updated": "已更新 {time}",
  "footer.refreshFailed": "刷新失败：{err}",
  "footer.keySaved": "已保存 {name} 密钥",
  "footer.keySaveFailed": "无法保存密钥：{err}",
  "footer.shortcutSaved": "快捷键已保存",
  "footer.shortcutCleared": "快捷键已清除",
  "footer.proxySaved": "代理已保存 — 重启后生效",
  "footer.autostartFailed": "开机启动失败：{err}",
  "footer.copied": "已复制到剪贴板",
  "footer.shareFailed": "分享失败：{err}",
  "footer.updateFailed": "更新失败：{err}",
  "footer.updateCheckFailed": "检查更新失败：{err}",
  "footer.openLinkFailed": "无法打开链接：{err}",
  "footer.twoStars": "每个服务最多加星 2 项",
  "footer.redeeming": "正在兑换重置额度…",
  "footer.redeemFailed": "兑换失败：{err}",
  "footer.configSaveFailed": "配置未保存，重启后可能丢失：{err}",
  "footer.traySyncFailed": "托盘显示更新失败，将自动重试：{err}",
  "footer.onenewapiSaved": "站点已保存",
  "footer.onenewapiDeleted": "站点已删除",
  "footer.onenewapiFailed": "One/New API：{err}",
  "footer.onenewapiNotCompatible": "该站点不是兼容 OneAPI / NewAPI 的面板",
  "footer.onenewapiDuplicate": "该站点已注册",
  "footer.onenewapiProbeFailed": "无法验证该站点：{err}",
  "footer.onenewapiKeySaved": "密钥已保存",

  "update.check": "正在检查更新…",
  "update.checkRetry": "↻ 重试检查",
  "update.to": "⬆ 更新到 v{version}",
  "update.installing": "正在安装…",
  "update.retry": "⬆ 更新到 v{version} — 重试",

  "settings.done": "← 完成",
  "settings.title": "设置",
  "settings.general": "常规",
  "settings.language": "语言",
  "settings.langAuto": "自动",
  "settings.langEn": "English",
  "settings.langZh": "中文",
  "settings.langRu": "Русский",
  "settings.refreshEvery": "刷新间隔",
  "settings.min": "分钟",
  "settings.startWithWindows": "开机启动",
  "settings.pacing": "始终显示消耗速度",
  "settings.trayShows": "托盘图标显示",
  "settings.pinAuto": "自动（第一个可用指标）",
  "settings.pinOption": "{name} — {label}",
  "settings.timeFormat": "时间格式",
  "settings.timeAuto": "自动",
  "settings.time12": "12 小时",
  "settings.time24": "24 小时",
  "settings.appearance": "外观",
  "settings.appearSystem": "跟随系统",
  "settings.appearLight": "浅色",
  "settings.appearDark": "深色",
  "settings.compact": "紧凑布局",
  "settings.minimal": "精简视图",
  "settings.minimalTip": "每张卡片只留加星（或第一行）用量，隐藏其余行、快捷链接和分享",
  "settings.glass": "液态玻璃效果",
  "settings.glassTip": "较慢的电脑可以关掉 — 会改成简单的纯色背景",
  "settings.reduceAnim": "减少动画",
  "settings.reduceAnimTip":
    "跳过卡片入场动画和日夜切换过渡。仍会遵守 Windows 自己的“动画效果”设置。",
  "settings.seasonal": "节日主题",
  "settings.snowfall": "飘雪效果",
  "settings.snowfallTip": "在圣诞主题中显示飘雪。关闭后保留配色和装饰。开启“减少动画”时不显示飘雪。",
  "settings.seasonalTip":
    "万圣节（10月20日至11月7日）和圣诞节（12月15日至1月2日）主题。关闭后保持默认外观。",
  "settings.showSpend": "显示总花费卡片",
  "settings.shortcut": "全局快捷键",
  "settings.shortcutPh": "例如 Ctrl+Shift+U",

  "settings.notifications": "通知",
  "settings.notifyNote": "每周或每月额度窗口重置，或额度变差时弹出 Windows 提醒 — 每个指标在每个重置周期只提醒一次。",
  "settings.notifyReset": "周额度重置（窗口恢复 100%）",
  "settings.notifyAlmost": "即将用完（剩余不足 10%）",
  "settings.notifyClose": "余量紧张",
  "settings.notifyRunout": "将会用完",

  "settings.network": "网络",
  "settings.useProxy": "使用代理",
  "settings.proxyUrl": "代理地址",
  "settings.networkNote":
    "启用后，外部服务请求和应用更新检查、下载会使用此代理；回环地址请求不走代理。修改后重启应用生效。本机用量接口：http://127.0.0.1:6736/v1/usage",

  "settings.apiKeys": "API 密钥",
  "settings.apiKeysNote":
    "只存在这台电脑上（%APPDATA%\\Pane）。留空再保存即可删除。",
  "settings.save": "保存",
  "settings.keyPlaceholder": "API 密钥",
  "settings.keyPhMinimax": "API 密钥 — 每个额外套餐保存一个",
  "settings.keyPhMoonshot": "sk-…（platform.kimi.ai 密钥）",
  "settings.keyPhKimi": "Kimi For Coding 订阅密钥（未用 kimi login 时填写）",
  "settings.keyPhCodebuff": "API 密钥（可从 CLI 自动读取）",
  "settings.keyPhKilo": "API 密钥（可从 CLI 自动读取）",
  "settings.keyPhAihubmix": "sk-…（可从 OpenCode 自动读取）",
  "settings.keyPhQwen": "sk-sp-…（可从环境变量自动读取）",

  "settings.codexDirs": "Codex 会话目录",
  "settings.codexDirsNote":
    "把其他电脑上的 Codex 会话算进来。用 OneDrive、Syncthing 或 scp 把它们的 ~/.codex 目录（或其中的 sessions 目录）同步/复制到这台电脑，然后在这里添加该目录。Pane 只读取它，每个会话只计一次。",
  "settings.codexDirsAdd": "添加",
  "settings.codexDirsAdded": "已添加目录",
  "settings.codexDirsRemoved": "已移除目录",
  "settings.codexDirsDup": "该目录已添加",
  "settings.codexDirsMax": "最多 10 个目录",
  "settings.codexDirRemove": "移除",

  "settings.advanced": "高级",
  "settings.advancedNote":
    "把所有偏好恢复成默认值，并重新检测已安装的工具。API 密钥和用量记录会保留。代理更改仍需重启。",
  "settings.resetAll": "重置全部设置",
  "settings.changelog": "更新说明 · 更新日志",
  "settings.website": "官网",
  "settings.github": "GitHub",
  "settings.customizeHint":
    "服务开关、行顺序和托盘加星在「自定义」里（侧栏的 ☰）。每个服务最多加星 2 项，作为托盘图标。",

  "settings.resetTitle": "重置全部设置？",
  "settings.resetBody":
    "主题、密度、通知、快捷键、代理、消耗速度、托盘加星和卡片布局都会回到默认。会重新检测已安装的工具。API 密钥和用量记录保留。代理更改仍需重启。",
  "settings.resetConfirm": "全部重置",

  "settings.onenewapi": "One/New API 站点",
  "settings.onenewapiNote":
    "注册兼容 OneAPI / NewAPI 的站点。密钥只保存在这台电脑（%APPDATA%\\Pane\\onenewapi.json），并只发送到该站点。空站点留在这里；添加密钥后才会出现卡片。",
  "settings.onenewapiFamily": "显示 One/New API 卡片",
  "settings.onenewapiFamilyTip":
    "一次关掉所有密钥卡片。自定义里的逐密钥开关会保留。",
  "settings.onenewapiAdd": "添加站点",
  "settings.onenewapiNamePh": "名称（可选）",
  "settings.onenewapiUrlPh": "https://host 或 http://host",
  "settings.onenewapiUrlRequired": "需要填写 Base URL",
  "settings.onenewapiEdit": "编辑",
  "settings.onenewapiDelete": "删除",
  "settings.onenewapiNoKeys": "还没有密钥",
  "settings.onenewapiDeleteTitle": "删除这个站点？",
  "settings.onenewapiDeleteBody": "将删除该站点及其 {n} 个 API 密钥。此操作无法撤销。",
  "settings.onenewapiDeleteConfirm": "删除站点",
  "settings.onenewapiMigrateTitle": "把该站点的密钥迁到新地址？",
  "settings.onenewapiMigrateBody":
    "将把 {n} 个 API 密钥改发到新来源，并丢弃这些卡片上一次成功的额度数据。",
  "settings.onenewapiMigrateConfirm": "迁移密钥",
  "settings.onenewapiAddKey": "添加密钥",
  "settings.onenewapiKeyLabelPh": "备注（可选）",
  "settings.onenewapiKeySecretPh": "API 密钥",
  "settings.onenewapiSaveKey": "保存密钥",
  "settings.onenewapiDeleteKey": "删除密钥",
  "settings.onenewapiKeyKeepHint": "留空则保留现有密钥",

  "dialog.cancel": "取消",
  "dialog.gotIt": "知道了",
  "dialog.changelog": "更新日志",
  "dialog.whatsNew": "v{version} 有什么新内容",

  "star.title": "喜欢 Pane 吗？",
  "star.body": "如果 Pane 帮你省了时间，在 GitHub 上点个 Star 能让这个开源项目被更多人看到。只需两秒。",
  "star.go": "去 GitHub 点 Star",
  "star.later": "以后再说",
  "star.never": "不再提醒",

  "card.notConnected": "未连接",
  "card.minimaxRefresh": "等待 MiniMax Code 更新登录状态。",
  "card.minimaxLastKnown": "上次更新：{when}。MiniMax Code 更新登录状态后，额度会自动刷新。",
  "card.outdated": "⚠ 数据过时",
  "card.showMore": "显示更多",
  "card.showLess": "收起",
  "card.share": "复制卡片为图片",
  "card.drag": "拖动以排序",
  "card.notStarted": "尚未开始",
  "card.notStartedTip": "发送第一条消息后，会话窗口才会开始计时。",
  "card.resetsSoon": "即将重置",
  "card.resetsIn": "{time}后重置",
  "card.resetsAt": "{when} 重置",
  "card.expires": "{when} 过期",
  "card.expiresSoon": "即将过期",
  "card.expiresIn": "{time}后过期",
  "card.expired": "已过期",
  "card.expiredAt": "{when} 已过期",
  "card.available": "可用",
  "card.nAvailable": "{n} 张可用",
  "card.creditDying": "这张额度将在 {time}后过期 — 不用就作废。",
  "card.pctUsed": "已用 {n}%",
  "card.pctLeft": "剩余 {n}%",
  "card.pctOfPool": "占额度池 {n}%",
  "card.noData": "暂无数据",
  "card.tokens": "{n} tokens",
  "card.tokensEst": "{cost} · {n} tokens · 估算",
  "card.tokensPlain": "{cost} · {n} tokens",

  "pace.limitReached": "已达上限",
  "pace.limitReachedTitle": "已达上限",
  "pace.limitAt": "{when} 达上限",
  "pace.limitIn": "{time}后达上限",
  "pace.overReset": "重置时大约超出上限 {n}%",
  "pace.fullReset": "重置时大约用满",
  "pace.spare": "大约剩 {n}% 余量",
  "pace.usedReset": "重置时大约用掉 {n}%",
  "pace.leftReset": "重置时大约剩 {n}%",

  "time.today": "今天 {time}",
  "time.tomorrow": "明天 {time}",
  "time.dateAt": "{date} {time}",
  "time.daysHours": "{d} 天 {h} 小时",
  "time.hoursMins": "{h} 小时 {m} 分",
  "time.mins": "{m} 分钟",

  "stale.lastFailed": "上次刷新失败",
  "stale.reloginDefault": "在设置里重新粘贴 API 密钥（或用该工具登录一次）",
  "stale.fixRetry": "Pane 会自动重试 — 除非一直失败，否则不用动手。",
  "stale.fixDone": "完成后 Pane 会自动恢复。",
  "stale.fixRelogin": "解决方法：{how} — 下次刷新时 Pane 会接上。",
  "stale.fix429": "对方在限流；Pane 会按对方要求的时间等待，然后自己重试。",
  "stale.fix5xx": "对方的接口出了问题；Pane 会自动重试直到恢复。",
  "stale.fixNet": "连不上对方 — 请检查网络（或设置里的代理）。",
  "stale.tail": "期间显示上次成功的数据。",
  "stale.relogin.claude": "在终端运行 `claude` 并登录",
  "stale.relogin.codex": "在终端运行 `codex login`",
  "stale.relogin.grok": "在终端运行 `grok` 并登录，或打开 Grok Build 重新登录",
  "stale.relogin.copilot": "在终端运行 `gh auth login`",
  "stale.relogin.devin": "在终端运行 `devin` 并登录",
  "stale.relogin.droid": "在终端运行 `droid` 并登录",
  "stale.relogin.opencode": "在终端运行 `opencode auth login`",
  "stale.relogin.antigravity": "打开 Antigravity 并重新登录",
  "stale.relogin.ollama": "确认 Ollama 正在运行",
  "stale.relogin.hermes": "打开一次 Hermes 桌面应用，让它写本地账本",
  "stale.relogin.kimi": "在终端运行 `kimi login`",

  "unpriced.tip":
    "有 {n} 次请求用了没有公开定价的模型（{models}）。tokens 已计入，但无法换成美元 — 所以真实花费会比显示的略高。",

  "spend.title": "总花费",
  "spend.scanning": "正在扫描会话日志…",
  "spend.emptyFirst":
    "还没有花费数据 — 等这台电脑上的 Claude Code、Codex 或其他 CLI 记下用量后就会出现。",
  "spend.emptyPeriod": "这段时间没有花费。",
  "spend.emptyPeriodTip": "这段时间没有记录花费。",
  "spend.info": "数据来自：{names}。都是根据各工具本地日志估算的。",
  "spend.clickTip": "{exact} — 根据本地会话日志计算。点击可改为显示{next}。",
  "spend.today": "今天",
  "spend.yesterday": "昨天",
  "spend.days30": "30 天",
  "spend.last30": "最近 30 天",
  "spend.trend": "用量趋势",
  "spend.trendTip":
    "最近 30 天（{from} – {to}）· 峰值 {tokens} tokens，在 {peak} · 来自本地日志",
  "spend.others": "其他",
  "spend.underEach": "每项低于 ${limit}：",
  "spend.metric.cost": "美元",
  "spend.metric.mtok": "每百万 tokens 成本",
  "spend.metric.tokens": "tokens",
  "spend.centerTokens": "tokens",
  "spend.noUsage": "无用量",
  "spend.of30": "占最近 30 天的 {n}%",
  "spend.noModelData": "这段时间没有按模型拆分的数据。",

  "metric.session": "会话",
  "metric.weekly": "每周",
  "metric.monthly": "每月",
  "metric.coreSession": "Core 会话",
  "metric.coreMonthly": "Core 每月",
  "metric.daily": "每天",
  "metric.fiveHours": "5 小时",
  "metric.plan": "套餐",
  "detail.keyNotAccepted": "密钥未被接受",
  "detail.cantRefresh": "无法刷新",
  "metric.video": "视频",
  "metric.usage": "用量",
  "metric.credits": "额度",
  "metric.creditsUsed": "已用额度",
  "metric.planCredits": "套餐额度",
  "metric.planTier": "套餐档位",
  "metric.wallet": "钱包",
  "metric.api": "API",
  "metric.balance": "余额",
  "metric.vouchers": "代金券",
  "metric.cash": "现金",
  "metric.limit": "上限",
  "metric.used": "已用",
  "metric.onDemand": "按量",
  "metric.firstPartyModels": "自家模型",
  "metric.usedBy": "用量构成",
  "metric.grokBot": "Grok Bot",
  "metric.otherModels": "其他模型",
  "metric.totalUsage": "总用量",
  "metric.bonus": "赠送",
  "metric.extraUsage": "额外用量",
  "metric.extraCredits": "额外额度",
  "metric.rateLimitResets": "速率限制重置",
  "metric.extraBalance": "额外余额",
  "metric.kiloPass": "Kilo Pass",
  "metric.reqToday": "今日请求",
  "metric.reqMonth": "本月请求",
  "metric.reqCycle": "本周期请求",
  "metric.lastUsed": "上次使用",
  "metric.recentModels": "最近使用的模型",
  "metric.via": "经由",
  "metric.sessions": "会话数",
  "metric.expiry": "到期",
  "metric.modelWeekly": "{model} 每周",

  "link.Status": "状态",
  "link.Dashboard": "控制台",
  "link.API balance": "API 余额",
  "link.Usage": "用量",
  "link.Credits": "额度",
  "link.Platform": "平台",
  "link.Activity": "活动",
  "link.API Keys": "API 密钥",
  "link.BigModel Keys": "智谱密钥",
  "link.Console": "控制台",
  "link.Coding Plan": "编程套餐",
  "link.Library": "模型库",
  "link.Site": "网站",
  "link.Quota": "配额",
  "link.API": "API",

  "welcome.title": "欢迎 👋",
  "welcome.body":
    "已根据这台电脑上的 AI 工具完成设置。可在「自定义」里排列卡片、给托盘指标加星，或隐藏某些行。",
  "welcome.open": "打开自定义",
  "welcome.dismiss": "关闭",

  "customize.done": "← 完成",
  "customize.starred": "已加星 {n} 项 · 拖动 ⠿ 排序",
  "customize.resetAll": "↺ 全部重置",
  "customize.resetAllTip": "恢复所有卡片的默认布局 — 不影响你的用量上限",
  "customize.resetLayout": "重置布局",
  "customize.resetLayoutTip": "恢复这张卡片的默认布局 — 不影响你的用量上限",
  "customize.enable": "启用此服务",
  "customize.expand": "展开",
  "customize.collapse": "收起",
  "customize.dragRows": "拖动以排序",
  "customize.dragProviders": "拖动以调整服务顺序",
  "customize.star": "加星到托盘（最多 2 项）",
  "customize.onDemand": "更多 — 藏在卡片的下拉箭头后面",
  "customize.noData": "还没有数据 — 先启用此服务并刷新。",
  "customize.resetTitle": "重置全部布局？",
  "customize.resetBody":
    "顺序、加星和隐藏的行会回到默认，并重新检测已安装的 AI 工具。你的用量上限不受影响。",
  "customize.resetConfirm": "全部重置",

  "resets.expiringSoon": "即将过期",
  "resets.use": "使用",
  "resets.nothingToResetTip": "目前没有可重置的用量",
  "resets.confirmTitle": "使用这次重置？",
  "resets.confirmBody": "立即重置你的用量限制。此操作无法撤销。",
  "resets.reset": "重置",
  "resets.cancel": "取消",
  "resets.resetting": "正在重置用量…",
  "resets.claimed": "重置成功，尽情使用！",
  "resets.noNeed": "你的用量目前无需重置",
  "resets.gone": "该重置已不可用",
  "resets.failed": "重置失败，请重试。",
  "resets.none": "你没有可用的速率限制重置",
  "resets.expiryUnknown": "无法获取过期时间",
  "metric.weeklyCapacity": "每周容量",
  "metric.cloudCredits": "云端额度",
  "cap.thisWeek": "本周",
  "cap.observedSoFar": "目前已观测",
  "cap.estAt100": "100% 预估",
  "cap.pastWeeks": "历史周",
  "cap.observed": "已观测",
  "cap.finalizing": "统计中",
  "cap.incompletePeak": "不完整（峰值 {n}%）",
  "cap.avg": "已观测周平均",
  "cap.footnote": "按 API 价格从本机日志折算——并非你的实际账单。其他设备上的用量不计入。",
  "cap.valueEst": "≈ {cost} · {n} tokens",
  "cap.valueObserved": "{cost} · {n} tokens",
  "cap.valueSoFar": "{cost} · 已用 {n}",
  "cap.collecting": "统计中…",

  "share.tagline": "用 Pane 盯紧你的 AI 订阅",
  "tray.left": "{label}：剩余 {n}%",

  "detail.unlimited": "无限制",
  "detail.moneyOfLeft": "{a} / {b} 剩余",
  "detail.moneyOfLeftCredits": "{a} / {b} 剩余 · {n} 额度",
  "detail.moneyLeftOf": "{a} / {b} 剩余",
  "detail.moneyOfUsed": "已用 {a} / {b}",
  "detail.moneyOfLimit": "{a} / {b} 上限",
  "detail.moneyOf": "{a} / {b}",
  "detail.moneyCredits": "{a} · {n} 额度",
  "detail.countCreditsUsed": "已用 {a} / {b} 额度",
  "detail.countOfLeft": "{a} / {b} 剩余",
  "detail.countOfUsed": "已用 {a} / {b}",
};

const ru: Dict = {
  "sidebar.theme": "Светлая / тёмная тема",
  "sidebar.themeToDark": "Переключить на тёмную тему",
  "sidebar.seasonOff": "Выключить тему Хэллоуина",
  "sidebar.seasonOn": "Включить тему Хэллоуина",
  "sidebar.christmasOff": "Выключить рождественскую тему",
  "sidebar.christmasOn": "Включить рождественскую тему",
  "sidebar.themeToLight": "Переключить на светлую тему",

  "sidebar.refresh": "Обновить сейчас",
  "sidebar.customize": "Настройка",
  "sidebar.settings": "Настройки",
  "settings.widgetMode": "Режим виджета",
  "settings.widgetModeTip": "Держать Pane закреплённым на экране как перемещаемый, сворачиваемый виджет — он остаётся видимым вместо автоскрытия.",
  "widget.barTitle": "Панель виджета Pane",
  "widget.collapse": "Свернуть в полоску",
  "widget.expand": "Развернуть",
  "widget.minimize": "Свернуть в трей",
  "widget.lock": "Закрепить положение виджета",
  "widget.unlock": "Открепить положение виджета",
  "sidebar.cards": "Навигация по карточкам",

  "footer.starting": "Запуск…",
  "footer.refreshing": "Обновление…",
  "footer.updated": "Обновлено {time}",
  "footer.refreshFailed": "Ошибка обновления: {err}",
  "footer.keySaved": "Ключ {name} сохранён",
  "footer.keySaveFailed": "Не удалось сохранить ключ: {err}",
  "settings.minimaxAccountRemove": "Удалить",
  "settings.minimaxAccountNameTip": "Название аккаунта — измените и нажмите Enter, чтобы переименовать",
  "footer.minimaxAccountAdded": "Добавлено: {name}",
  "footer.minimaxAccountRemoved": "Удалено: {name}",
  "footer.minimaxAccountFailed": "Аккаунт MiniMax: {err}",
  "footer.shortcutSaved": "Ярлык сохранён",
  "footer.shortcutCleared": "Ярлык сброшен",
  "footer.proxySaved": "Прокси сохранён — заработает после перезапуска",
  "footer.autostartFailed": "Автозапуск не удался: {err}",
  "footer.copied": "Скопировано в буфер",
  "footer.shareFailed": "Не удалось поделиться: {err}",
  "footer.updateFailed": "Ошибка обновления: {err}",
  "footer.updateCheckFailed": "Ошибка проверки обновлений: {err}",
  "footer.openLinkFailed": "Не удалось открыть ссылку: {err}",
  "footer.twoStars": "Не больше 2 звёзд на сервис",
  "footer.redeeming": "Применяем сброс лимита…",
  "footer.redeemFailed": "Не удалось применить сброс: {err}",
  "footer.configSaveFailed": "Настройки не сохранены и могут быть утеряны после перезапуска: {err}",
  "footer.traySyncFailed": "Не удалось обновить значок в трее; будет повторная попытка: {err}",

  "update.check": "Проверка обновлений…",
  "update.checkRetry": "↻ Повторить проверку",
  "update.to": "⬆ Обновить до v{version}",
  "update.installing": "Установка…",
  "update.retry": "⬆ Обновить до v{version} — повторить",

  "settings.done": "← Готово",
  "settings.title": "Настройки",
  "settings.general": "Общие",
  "settings.language": "Язык",
  "settings.langAuto": "Авто",
  "settings.langEn": "English",
  "settings.langZh": "中文",
  "settings.langRu": "Русский",
  "settings.refreshEvery": "Обновлять каждые",
  "settings.min": "мин",
  "settings.startWithWindows": "Запускать с Windows",
  "settings.pacing": "Всегда показывать темп",
  "settings.trayShows": "Значок в трее показывает",
  "settings.pinAuto": "Авто (первый живой показатель)",
  "settings.pinOption": "{name} — {label}",
  "settings.timeFormat": "Формат времени",
  "settings.timeAuto": "Авто",
  "settings.time12": "12 часов",
  "settings.time24": "24 часа",
  "settings.appearance": "Оформление",
  "settings.appearSystem": "Как в системе",
  "settings.appearLight": "Светлая",
  "settings.appearDark": "Тёмная",
  "settings.compact": "Компактный вид",
  "settings.minimal": "Минимальный вид",
  "settings.minimalTip":
    "Одна отмеченная (или первая) строка на карточке — без лишних строк, ссылок и кнопки «поделиться»",
  "settings.glass": "Эффект жидкого стекла",
  "settings.glassTip":
    "На слабых ПК лучше выключить — вместо стекла будет простой фон",
  "settings.reduceAnim": "Меньше анимации",
  "settings.reduceAnimTip":
    "Пропустить появление карточек и переход день/ночь. Настройка Windows «Эффекты анимации» всё равно учитывается.",
  "settings.seasonal": "Сезонные темы",
  "settings.snowfall": "Снегопад",
  "settings.snowfallTip": "Падающий снег в рождественской теме. При отключении цвета и украшения сохранятся. В режиме «Меньше анимации» снег не идёт.",
  "settings.seasonalTip":
    "Хэллоуин (20 октября – 7 ноября) и Рождество (15 декабря – 2 января). Выключите, чтобы оставить обычный вид.",
  "settings.showSpend": "Показывать карточку общих трат",
  "settings.shortcut": "Глобальная горячая клавиша",
  "settings.shortcutPh": "например Ctrl+Shift+U",

  "settings.notifications": "Уведомления",
  "settings.notifyNote":
    "Всплывающие уведомления Windows, когда недельное или месячное окно квоты сбрасывается или квота ухудшается — один раз на показатель за период сброса.",
  "settings.notifyReset": "Сброс недельного лимита (окно снова 100%)",
  "settings.notifyAlmost": "Почти кончилось (осталось <10%)",
  "settings.notifyClose": "Запас на исходе",
  "settings.notifyRunout": "Кончится до сброса",

  "settings.network": "Сеть",
  "settings.useProxy": "Использовать прокси",
  "settings.proxyUrl": "Адрес прокси",
  "settings.networkNote":
    "При включении прокси используется для запросов к внешним сервисам, проверки и загрузки обновлений; запросы к адресам обратной петли идут напрямую. Изменения вступают в силу после перезапуска приложения. Локальный API статистики: http://127.0.0.1:6736/v1/usage",

  "settings.apiKeys": "Ключи API",
  "settings.apiKeysNote":
    "Хранятся только на этом ПК (%APPDATA%\\Pane). Оставьте пустым и сохраните, чтобы удалить.",
  "settings.save": "Сохранить",
  "settings.keyPlaceholder": "Ключ API",
  "settings.keyPhMinimax": "Ключ API — по одному на каждый дополнительный тариф",
  "settings.keyPhMoonshot": "sk-… (ключ platform.kimi.ai)",
  "settings.keyPhKimi": "Ключ подписки Kimi For Coding (если не используете kimi login)",
  "settings.keyPhCodebuff": "Ключ API (можно взять из CLI)",
  "settings.keyPhKilo": "Ключ API (можно взять из CLI)",
  "settings.keyPhAihubmix": "sk-… (можно взять из OpenCode)",
  "settings.keyPhQwen": "sk-sp-… (можно взять из переменных среды)",

  "settings.codexDirs": "Папки сессий Codex",
  "settings.codexDirsNote":
    "Учитывайте сессии Codex с других машин. Синхронизируйте или скопируйте их папку ~/.codex (или её подпапку sessions) на этот ПК через OneDrive, Syncthing или scp и добавьте её здесь. Pane только читает её и считает каждую сессию один раз.",
  "settings.codexDirsAdd": "Добавить",
  "settings.codexDirsAdded": "Папка добавлена",
  "settings.codexDirsRemoved": "Папка удалена",
  "settings.codexDirsDup": "Папка уже добавлена",
  "settings.codexDirsMax": "Не более 10 папок",
  "settings.codexDirRemove": "Удалить",

  "settings.advanced": "Дополнительно",
  "settings.advancedNote":
    "Вернёт все настройки к значениям по умолчанию и заново найдёт установленные инструменты. Ключи API и история использования останутся. Смена прокси по-прежнему требует перезапуска.",
  "settings.resetAll": "Сбросить все настройки",
  "settings.changelog": "Что нового · Журнал изменений",
  "settings.website": "Сайт",
  "settings.github": "GitHub",
  "settings.customizeHint":
    "Сервисы, порядок строк и звёзды трея — в «Настройка» (☰ в боковой панели). Там можно отметить до 2 показателей на сервис — они появятся значками в трее.",

  "settings.resetTitle": "Сбросить все настройки?",
  "settings.resetBody":
    "Тема, плотность, уведомления, ярлык, прокси, темп, звёзды трея и раскладки карточек вернутся к значениям по умолчанию. Установленные инструменты будут найдены заново. Ключи API и история использования останутся. Смена прокси по-прежнему требует перезапуска.",
  "settings.resetConfirm": "Сбросить всё",

  "dialog.cancel": "Отмена",
  "dialog.gotIt": "Понятно",
  "dialog.changelog": "Журнал изменений",
  "dialog.whatsNew": "Что нового в v{version}",

  "star.title": "Нравится Pane?",
  "star.body": "Если Pane экономит вам время, звезда на GitHub помогает этому открытому проекту. Это займёт две секунды.",
  "star.go": "Поставить звезду",
  "star.later": "Позже",
  "star.never": "Больше не спрашивать",

  "card.notConnected": "Не подключено",
  "card.minimaxRefresh": "Ожидание обновления сеанса MiniMax Code.",
  "card.minimaxLastKnown": "Последнее обновление: {when}. Данные обновятся, когда MiniMax Code продлит сеанс.",
  "card.outdated": "⚠ Данные устарели",
  "card.showMore": "Ещё",
  "card.showLess": "Свернуть",
  "card.share": "Скопировать карточку как изображение",
  "card.drag": "Перетащите, чтобы изменить порядок",
  "card.notStarted": "Ещё не началось",
  "card.notStartedTip": "Окно начнётся после первого сообщения.",
  "card.resetsSoon": "Скоро сброс",
  "card.resetsIn": "Сброс через {time}",
  "card.resetsAt": "Сброс {when}",
  "card.expires": "Истекает {when}",
  "card.expiresSoon": "Скоро истечёт",
  "card.expiresIn": "Истекает через {time}",
  "card.expired": "Истекло",
  "card.expiredAt": "Истекло {when}",
  "card.available": "Доступно",
  "card.nAvailable": "{n} доступно",
  "card.creditDying": "Этот кредит истечёт через {time} — используйте или пропадёт.",
  "card.pctUsed": "Использовано {n}%",
  "card.pctLeft": "Осталось {n}%",
  "card.pctOfPool": "{n}% пула",
  "card.noData": "Нет данных",
  "card.tokens": "{n} tokens",
  "card.tokensEst": "{cost} · {n} tokens · оценка",
  "card.tokensPlain": "{cost} · {n} tokens",

  "pace.limitReached": "Лимит исчерпан",
  "pace.limitReachedTitle": "Лимит исчерпан",
  "pace.limitAt": "Лимит {when}",
  "pace.limitIn": "Лимит через {time}",
  "pace.overReset": "~{n}% сверх лимита к сбросу",
  "pace.fullReset": "~100% к сбросу",
  "pace.spare": "запас ~{n}%",
  "pace.usedReset": "~{n}% будет использовано к сбросу",
  "pace.leftReset": "~{n}% останется к сбросу",

  "time.today": "сегодня в {time}",
  "time.tomorrow": "завтра в {time}",
  "time.dateAt": "{date} в {time}",
  "time.daysHours": "{d}д {h}ч",
  "time.hoursMins": "{h}ч {m}м",
  "time.mins": "{m}м",

  "stale.lastFailed": "Последнее обновление не удалось",
  "stale.reloginDefault":
    "снова вставьте ключ API в Настройках (или войдите в инструмент один раз)",
  "stale.fixRetry": "Pane сам повторяет попытки — ничего делать не нужно, пока это не затянется.",
  "stale.fixDone": "Pane восстановится сам, как только это будет сделано.",
  "stale.fixRelogin": "Что сделать: {how} — Pane подхватит это при следующем обновлении.",
  "stale.fix429":
    "Сервис ограничивает частоту запросов; Pane ждёт ровно столько, сколько просили, и повторяет сам.",
  "stale.fix5xx":
    "У сервиса сбой API; Pane повторяет попытки, пока тот не восстановится.",
  "stale.fixNet":
    "Pane не достучался до сервиса — проверьте интернет (или прокси в Настройках).",
  "stale.tail": "Пока показываем последние хорошие данные.",
  "stale.relogin.claude": "запустите `claude` в терминале и войдите",
  "stale.relogin.codex": "запустите `codex login` в терминале",
  "stale.relogin.grok": "запустите `grok` в терминале и войдите или откройте Grok Build и войдите снова",
  "stale.relogin.copilot": "запустите `gh auth login` в терминале",
  "stale.relogin.devin": "запустите `devin` в терминале и войдите",
  "stale.relogin.droid": "запустите `droid` в терминале и войдите",
  "stale.relogin.opencode": "запустите `opencode auth login` в терминале",
  "stale.relogin.antigravity": "откройте Antigravity и войдите снова",
  "stale.relogin.ollama": "убедитесь, что Ollama запущена",
  "stale.relogin.hermes":
    "откройте приложение Hermes один раз, чтобы оно записало локальный журнал",
  "stale.relogin.kimi": "запустите `kimi login` в терминале",

  "unpriced.tip":
    "{n} запросов шли на модели без публичных цен ({models}). Токены учтены, но в доллары их не перевести — реальная стоимость чуть выше, чем на экране.",

  "spend.title": "Всего потрачено",
  "spend.scanning": "Сканирование журналов сессий…",
  "spend.emptyFirst":
    "Пока нет данных о тратах — появятся, когда Claude Code, Codex или другой CLI запишет использование на этом ПК.",
  "spend.emptyPeriod": "За этот период трат нет.",
  "spend.emptyPeriodTip": "За этот период траты не записаны.",
  "spend.info":
    "Источники: {names}. Все цифры — локальные оценки по журналам самих инструментов.",
  "spend.clickTip":
    "{exact} — посчитано локально по журналам сессий. Нажмите, чтобы показать {next}.",
  "spend.today": "Сегодня",
  "spend.yesterday": "Вчера",
  "spend.days30": "30 дней",
  "spend.last30": "Последние 30 дней",
  "spend.trend": "Динамика",
  "spend.trendTip":
    "Последние 30 дней ({from} – {to}) · пик {tokens} tokens {peak} · из локальных журналов",
  "spend.others": "Другие",
  "spend.underEach": "Каждый меньше ${limit}:",
  "spend.metric.cost": "доллары",
  "spend.metric.mtok": "стоимость за млн токенов",
  "spend.metric.tokens": "tokens",
  "spend.centerTokens": "tokens",
  "spend.noUsage": "Нет использования",
  "spend.of30": "{n}% за последние 30 дней",
  "spend.noModelData": "За этот период нет разбивки по моделям.",

  "metric.session": "Сессия",
  "metric.weekly": "За неделю",
  "metric.monthly": "За месяц",
  "metric.coreSession": "Core-сессия",
  "metric.coreMonthly": "Core за месяц",
  "metric.daily": "За день",
  "metric.fiveHours": "5 часов",
  "metric.plan": "Тариф",
  "detail.keyNotAccepted": "Ключ не принят",
  "detail.cantRefresh": "Не удаётся обновить",
  "metric.video": "Видео",
  "metric.usage": "Использование",
  "metric.credits": "Кредиты",
  "metric.creditsUsed": "Использовано кредитов",
  "metric.planCredits": "Кредиты плана",
  "metric.planTier": "Тариф плана",
  "metric.wallet": "Кошелёк",
  "metric.api": "API",
  "metric.balance": "Баланс",
  "metric.vouchers": "Ваучеры",
  "metric.cash": "Наличные",
  "metric.limit": "Лимит",
  "metric.used": "Использовано",
  "metric.onDemand": "По факту",
  "metric.firstPartyModels": "Свои модели",
  "metric.usedBy": "Расход по продуктам",
  "metric.grokBot": "Grok Bot",
  "metric.otherModels": "Другие модели",
  "metric.totalUsage": "Всего",
  "metric.bonus": "Бонус",
  "metric.extraUsage": "Дополнительно",
  "metric.extraCredits": "Доп. кредиты",
  "metric.rateLimitResets": "Сбросы лимитов",
  "metric.extraBalance": "Доп. баланс",
  "metric.kiloPass": "Kilo Pass",
  "metric.reqToday": "Запросы сегодня",
  "metric.reqMonth": "Запросы в этом месяце",
  "metric.reqCycle": "Запросы за цикл",
  "metric.lastUsed": "Последнее использование",
  "metric.recentModels": "Недавние модели",
  "metric.via": "Через",
  "metric.sessions": "Сессии",
  "metric.modelWeekly": "{model} за неделю",

  "link.Status": "Статус",
  "link.Dashboard": "Панель",
  "link.API balance": "Баланс API",
  "link.Usage": "Использование",
  "link.Credits": "Кредиты",
  "link.Platform": "Платформа",
  "link.Activity": "Активность",
  "link.API Keys": "Ключи API",
  "link.BigModel Keys": "Ключи BigModel",
  "link.Console": "Консоль",
  "link.Coding Plan": "Тариф для кода",
  "link.Library": "Библиотека",
  "link.Site": "Сайт",
  "link.Quota": "Квота",
  "link.API": "API",

  "welcome.title": "Добро пожаловать 👋",
  "welcome.body":
    "Настроены инструменты ИИ, найденные на этом ПК. Карточки, звёзды трея и скрытые строки — в «Настройка».",
  "welcome.open": "Открыть настройку",
  "welcome.dismiss": "Закрыть",

  "customize.done": "← Готово",
  "customize.starred": "Отмечено {n} · перетащите ⠿, чтобы изменить порядок",
  "customize.resetAll": "↺ Сбросить всё",
  "customize.resetAllTip":
    "Вернуть раскладки всех карточек по умолчанию — лимиты использования не трогает",
  "customize.resetLayout": "Сбросить раскладку",
  "customize.resetLayoutTip":
    "Вернуть раскладку этой карточки по умолчанию — лимиты использования не трогает",
  "customize.enable": "Включить сервис",
  "customize.expand": "Развернуть",
  "customize.collapse": "Свернуть",
  "customize.dragRows": "Перетащите, чтобы изменить порядок",
  "customize.dragProviders": "Перетащите, чтобы изменить порядок сервисов",
  "customize.star": "Звезда в трее (не больше 2)",
  "customize.onDemand": "Ещё — за стрелкой на карточке",
  "customize.noData": "Пока нет данных — сначала включите этот сервис и обновите.",
  "customize.resetTitle": "Сбросить все раскладки?",
  "customize.resetBody":
    "Порядок, звёзды и скрытые строки вернутся к значениям по умолчанию, установленные инструменты ИИ будут найдены заново. Лимиты использования не изменятся.",
  "customize.resetConfirm": "Сбросить всё",

  "resets.expiringSoon": "Скоро истекает",
  "resets.use": "Использовать",
  "resets.nothingToResetTip": "Сейчас нечего сбрасывать",
  "resets.confirmTitle": "Использовать этот сброс?",
  "resets.confirmBody": "Немедленно сбросить лимиты использования. Это нельзя отменить.",
  "resets.reset": "Сбросить",
  "resets.cancel": "Отмена",
  "resets.resetting": "Сбрасываем лимиты…",
  "resets.claimed": "Сброс выполнен. Приятной работы!",
  "resets.noNeed": "Ваши лимиты пока не нуждаются в сбросе",
  "resets.gone": "Этот сброс больше недоступен",
  "resets.failed": "Не удалось сбросить лимиты. Попробуйте ещё раз.",
  "resets.none": "У вас нет сбросов лимитов",
  "resets.expiryUnknown": "Время истечения недоступно",
  "metric.weeklyCapacity": "Недельная ёмкость",
  "metric.cloudCredits": "Облачные кредиты",
  "cap.thisWeek": "Эта неделя",
  "cap.observedSoFar": "Пока наблюдено",
  "cap.estAt100": "Оценка при 100%",
  "cap.pastWeeks": "Прошлые недели",
  "cap.observed": "Полная",
  "cap.finalizing": "уточняется",
  "cap.incompletePeak": "Неполная (пик {n}%)",
  "cap.avg": "Среднее по полным неделям",
  "cap.footnote": "Эквивалент цены API по логам этого ПК — не сумма к оплате. Использование на других устройствах не учитывается.",
  "cap.valueEst": "≈ {cost} · {n} tokens",
  "cap.valueObserved": "{cost} · {n} tokens",
  "cap.valueSoFar": "{cost} · пока {n}",
  "cap.collecting": "собираем…",

  "share.tagline": "Следите за подписками ИИ с Pane",
  "tray.left": "{label}: осталось {n}%",

  "detail.unlimited": "Без лимита",
  "detail.moneyOfLeft": "{a} / {b} осталось",
  "detail.moneyOfLeftCredits": "{a} / {b} осталось · {n} кредитов",
  "detail.moneyLeftOf": "{a} / {b} осталось",
  "detail.moneyOfUsed": "Использовано {a} / {b}",
  "detail.moneyOfLimit": "{a} / {b} лимит",
  "detail.moneyOf": "{a} / {b}",
  "detail.moneyCredits": "{a} · {n} кредитов",
  "detail.countCreditsUsed": "Использовано {a} / {b} кредитов",
  "detail.countOfLeft": "{a} / {b} осталось",
  "detail.countOfUsed": "Использовано {a} / {b}",
};

const METRIC_KEYS: Record<string, string> = {
  "Total quota": "metric.totalQuota",
  "Remaining amount": "metric.remainingAmount",
  Type: "metric.type",
  Status: "metric.status",
  Subscription: "metric.subscription",
  "Today requests": "metric.todayRequests",
  "Today tokens": "metric.todayTokens",
  "Today actual cost": "metric.todayActualCost",
  "Total requests": "metric.totalRequests",
  "Total tokens": "metric.totalTokens",
  "Total actual cost": "metric.totalActualCost",
  Session: "metric.session",
  Weekly: "metric.weekly",
  Monthly: "metric.monthly",
  "Core session": "metric.coreSession",
  "Core monthly": "metric.coreMonthly",
  Daily: "metric.daily",
  "5 Hours": "metric.fiveHours",
  Plan: "metric.plan",
  Video: "metric.video",
  Usage: "metric.usage",
  Credits: "metric.credits",
  "Credits used": "metric.creditsUsed",
  "Plan Credits": "metric.planCredits",
  "Plan tier": "metric.planTier",
  Wallet: "metric.wallet",
  API: "metric.api",
  Balance: "metric.balance",
  Vouchers: "metric.vouchers",
  Cash: "metric.cash",
  Limit: "metric.limit",
  Used: "metric.used",
  "On-demand": "metric.onDemand",
  "First-party Models": "metric.firstPartyModels",
  "Used by": "metric.usedBy",
  "Grok Bot": "metric.grokBot",
  "Other Models": "metric.otherModels",
  "Total usage": "metric.totalUsage",
  Bonus: "metric.bonus",
  "Extra usage": "metric.extraUsage",
  "Extra credits": "metric.extraCredits",
  "Rate Limit Resets": "metric.rateLimitResets",
  "Weekly capacity": "metric.weeklyCapacity",
  "Cloud credits": "metric.cloudCredits",
  "Extra balance": "metric.extraBalance",
  "Kilo Pass": "metric.kiloPass",
  "Requests today": "metric.reqToday",
  "Requests this month": "metric.reqMonth",
  "Requests this cycle": "metric.reqCycle",
  "Last used": "metric.lastUsed",
  "Recent models": "metric.recentModels",
  Via: "metric.via",
  Sessions: "metric.sessions",
  Expiry: "metric.expiry",
  "Usage Trend": "spend.trend",
  Today: "spend.today",
  Yesterday: "spend.yesterday",
  "Last 30 Days": "spend.last30",
  Others: "spend.others",
};

let active: Locale = "en";
/// Filled from Rust `system_ui_locale` so Auto matches tray/toasts.
let systemLocale: Locale | null = null;

function detectSystemLocale(): Locale {
  const lang = (navigator.language || "").toLowerCase();
  if (lang.startsWith("zh")) return "zh";
  if (lang.startsWith("ru")) return "ru";
  return "en";
}

export function setSystemLocale(locale: Locale): void {
  systemLocale = locale;
}

export function resolveLocale(pref: string | undefined): Locale {
  if (pref === "zh" || pref === "en" || pref === "ru") return pref;
  return systemLocale ?? detectSystemLocale();
}

export function normalizeLocalePref(raw: unknown): LocalePref {
  return raw === "en" || raw === "zh" || raw === "ru" || raw === "auto" ? raw : "auto";
}

export function setActiveLocale(locale: Locale): void {
  active = locale;
}

function getLocale(): Locale {
  return active;
}

export function localeTag(): string {
  if (active === "zh") return "zh-CN";
  if (active === "ru") return "ru-RU";
  return "en-US";
}

export function t(key: string, vars?: Record<string, string | number>): string {
  const dict = active === "zh" ? zh : active === "ru" ? ru : en;
  let s = dict[key] ?? en[key] ?? key;
  if (vars) {
    for (const [k, v] of Object.entries(vars)) {
      s = s.split(`{${k}}`).join(String(v));
    }
  }
  return s;
}

export function displayMetricLabel(label: string): string {
  const key = METRIC_KEYS[label];
  if (key) return t(key);
  if (label.endsWith(" weekly")) {
    return t("metric.modelWeekly", { model: label.slice(0, -7) });
  }
  // "5 Hours · Account 2" (an extra MiniMax plan's row): translate the
  // row name, keep the account's name.
  const at = label.indexOf(" · ");
  const baseKey = at > 0 ? METRIC_KEYS[label.slice(0, at)] : undefined;
  if (baseKey) return `${t(baseKey)}${label.slice(at)}`;
  return label;
}

export function displayLinkLabel(label: string): string {
  const key = `link.${label}`;
  const translated = t(key);
  return translated === key ? label : translated;
}

/// Rust still emits English captions ("$21.80 of $79.56 left · 545 credits").
/// Translate the known shapes at paint time so layout keys stay English.
export function displayMetricDetail(text: string): string {
  if (getLocale() === "en" || !text) return text;
  const reset = text.match(/^(.*) · Resets (\d{4}-\d{2}-\d{2} \d{2}:\d{2} UTC)$/);
  if (reset) return `${displayMetricDetail(reset[1])} · ${t("card.resetsAt", { when: reset[2] })}`;
  const states: Record<string, string> = {
    Unknown: "detail.unknown", Expired: "detail.expired", "Quota exhausted": "detail.exhausted",
    Disabled: "detail.disabled", Overdue: "detail.overdue", Wallet: "detail.wallet",
    "Key not accepted": "detail.keyNotAccepted", "Can't refresh": "detail.cantRefresh",
    "Key quota": "detail.keyQuota", Subscription: "detail.subscription", "Unknown type": "detail.unknownType",
  };
  if (states[text]) return t(states[text]);
  const stateParts = text.split(" · ");
  if (stateParts.length > 1 && stateParts.every((part) => states[part])) {
    return stateParts.map((part) => t(states[part])).join(" · ");
  }
  const money = "\\$[\\d,]+(?:\\.\\d+)?K?";
  const num = "[\\d,]+(?:\\.\\d+)?";
  let m = text.match(new RegExp(`^(${money}) of (${money}) left(?: · (\\d+) credits)?$`, "i"));
  if (m) {
    return m[3]
      ? t("detail.moneyOfLeftCredits", { a: m[1], b: m[2], n: m[3] })
      : t("detail.moneyOfLeft", { a: m[1], b: m[2] });
  }
  m = text.match(new RegExp(`^(${money}) left of (${money})$`, "i"));
  if (m) return t("detail.moneyLeftOf", { a: m[1], b: m[2] });
  m = text.match(new RegExp(`^(${money}) of (${money}) used$`, "i"));
  if (m) return t("detail.moneyOfUsed", { a: m[1], b: m[2] });
  m = text.match(new RegExp(`^(${money}) of (${money}) limit$`, "i"));
  if (m) return t("detail.moneyOfLimit", { a: m[1], b: m[2] });
  m = text.match(new RegExp(`^(${money}) of (${money})$`, "i"));
  if (m) return t("detail.moneyOf", { a: m[1], b: m[2] });
  m = text.match(new RegExp(`^(${money}) · (\\d+) credits$`, "i"));
  if (m) return t("detail.moneyCredits", { a: m[1], n: m[2] });
  m = text.match(new RegExp(`^(${num}) of (${num}) credits used$`, "i"));
  if (m) return t("detail.countCreditsUsed", { a: m[1], b: m[2] });
  m = text.match(new RegExp(`^(${num}) of (${num}) used$`, "i"));
  if (m) return t("detail.countOfUsed", { a: m[1], b: m[2] });
  m = text.match(new RegExp(`^(${num}) of (${num}) left$`, "i"));
  if (m) return t("detail.countOfLeft", { a: m[1], b: m[2] });
  if (/^available$/i.test(text.trim())) return t("card.available");
  if (/^unlimited$/i.test(text.trim())) return t("detail.unlimited");
  return text;
}

export function applyStaticI18n(): void {
  document.documentElement.lang = localeTag();
  document.querySelectorAll<HTMLElement>("[data-i18n]").forEach((el) => {
    const key = el.dataset.i18n;
    if (key) el.textContent = t(key);
  });
  document.querySelectorAll<HTMLElement>("[data-i18n-html]").forEach((el) => {
    const key = el.dataset.i18nHtml;
    if (key) el.innerHTML = t(key);
  });
  document.querySelectorAll<HTMLElement>("[data-i18n-title]").forEach((el) => {
    const key = el.dataset.i18nTitle;
    if (key) {
      el.title = t(key);
      delete el.dataset.tip;
    }
  });
  document.querySelectorAll<HTMLElement>("[data-i18n-placeholder]").forEach((el) => {
    const key = el.dataset.i18nPlaceholder;
    if (key && "placeholder" in el) {
      (el as HTMLInputElement).placeholder = t(key);
    }
  });
  document.querySelectorAll<HTMLElement>("[data-i18n-aria]").forEach((el) => {
    const key = el.dataset.i18nAria;
    if (key) el.setAttribute("aria-label", t(key));
  });
}
