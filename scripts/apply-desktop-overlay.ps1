param(
    [string]$DesktopDir = "clients/desktop",
    [string]$GramCoreHeader = "crates/gram-core/include/gram_core.h"
)

$ErrorActionPreference = "Stop"
$Root = Split-Path -Parent $PSScriptRoot
$OverlayDir = Join-Path $Root "desktop-overlay"
$TargetDesktop = if ([System.IO.Path]::IsPathRooted($DesktopDir)) { $DesktopDir } else { Join-Path $Root $DesktopDir }

Write-Host "Applying Nexogram overlay to $TargetDesktop..." -ForegroundColor Cyan

# 1. Copy overlay C++ files and gram_core.h
$SyncDest = Join-Path $TargetDesktop "Telegram\SourceFiles\ayu\features\gram_sync"
New-Item -ItemType Directory -Force -Path $SyncDest | Out-Null
Copy-Item -Path (Join-Path $OverlayDir "Telegram\SourceFiles\ayu\features\gram_sync\*") -Destination $SyncDest -Force
Copy-Item -Path (Join-Path $Root $GramCoreHeader) -Destination (Join-Path $SyncDest "gram_core.h") -Force

# 2. Rebrand version.h -> Nexogram
$VersionFile = Join-Path $TargetDesktop "Telegram\SourceFiles\core\version.h"
if (Test-Path $VersionFile) {
    $v = Get-Content $VersionFile -Raw
    $v = $v -replace '"AyuGram for Windows"_cs', '"Nexogram for Windows"_cs'
    $v = $v -replace '"AyuGram Desktop"_cs', '"Nexogram Desktop"_cs'
    $v = $v -replace '"AyuGram"_cs', '"Nexogram"_cs'
    Set-Content -Path $VersionFile -Value $v -Encoding UTF8 -NoNewline
    Write-Host "Rebranded version.h to Nexogram." -ForegroundColor Green
}

# 3. Register gram_sync_bridge in Telegram/CMakeLists.txt
$CmakeFile = Join-Path $TargetDesktop "Telegram\CMakeLists.txt"
if (Test-Path $CmakeFile) {
    $c = Get-Content $CmakeFile -Raw
    if ($c -notmatch "gram_sync_bridge\.cpp") {
        $c = $c -replace "ayu/ayu_worker\.cpp", "ayu/ayu_worker.cpp`n        ayu/features/gram_sync/gram_sync_bridge.cpp`n        ayu/features/gram_sync/gram_sync_bridge.h"
        $c += "`ntarget_link_libraries(Telegram PRIVATE `${CMAKE_CURRENT_SOURCE_DIR}/SourceFiles/ayu/features/gram_sync/gram_core.dll.lib)"
        Set-Content -Path $CmakeFile -Value $c -Encoding UTF8 -NoNewline
        Write-Host "Registered gram_sync_bridge in CMakeLists.txt." -ForegroundColor Green
    }
}

# 4. Patch ayu_settings.h with Cloud Sync settings
$SettingsH = Join-Path $TargetDesktop "Telegram\SourceFiles\ayu\ayu_settings.h"
if (Test-Path $SettingsH) {
    $h = Get-Content $SettingsH -Raw
    if ($h -notmatch "cloudSyncUrl") {
        $getters = @"
	[[nodiscard]] bool cloudSyncEnabled() const { return _cloudSyncEnabled.current(); }
	void setCloudSyncEnabled(bool val);
	[[nodiscard]] rpl::producer<bool> cloudSyncEnabledValue() const { return _cloudSyncEnabled.value(); }
	[[nodiscard]] QString cloudSyncUrl() const { return _cloudSyncUrl.current(); }
	void setCloudSyncUrl(const QString &val);
	[[nodiscard]] rpl::producer<QString> cloudSyncUrlValue() const { return _cloudSyncUrl.value(); }
	[[nodiscard]] QString cloudSyncToken() const { return _cloudSyncToken.current(); }
	void setCloudSyncToken(const QString &val);
	[[nodiscard]] rpl::producer<QString> cloudSyncTokenValue() const { return _cloudSyncToken.value(); }
	[[nodiscard]] int64 cloudSyncLastSeq() const { return _cloudSyncLastSeq.current(); }
	void setCloudSyncLastSeq(int64 val);

	friend void to_json(nlohmann::json &j, const AyuSettings &s);
"@
        $h = $h -replace "\tfriend void to_json\(nlohmann::json &j, const AyuSettings &s\);", $getters

        $fields = @"
	rpl::variable<bool> _cloudSyncEnabled = true;
	rpl::variable<QString> _cloudSyncUrl;
	rpl::variable<QString> _cloudSyncToken;
	rpl::variable<int64> _cloudSyncLastSeq = 0;

	rpl::variable<bool> _useGlobalGhostMode = true;
"@
        $h = $h -replace "\trpl::variable<bool> _useGlobalGhostMode = true;", $fields
        Set-Content -Path $SettingsH -Value $h -Encoding UTF8 -NoNewline
        Write-Host "Patched ayu_settings.h." -ForegroundColor Green
    }
}

# 5. Patch ayu_settings.cpp with Cloud Sync setters & JSON serialization
$SettingsCpp = Join-Path $TargetDesktop "Telegram\SourceFiles\ayu\ayu_settings.cpp"
if (Test-Path $SettingsCpp) {
    $cpp = Get-Content $SettingsCpp -Raw
    if ($cpp -notmatch "setCloudSyncUrl") {
        $setters = @"
void AyuSettings::setCloudSyncEnabled(bool val) {
	if (_cloudSyncEnabled.current() == val) return;
	_cloudSyncEnabled = val;
	save();
}

void AyuSettings::setCloudSyncUrl(const QString &val) {
	if (_cloudSyncUrl.current() == val) return;
	_cloudSyncUrl = val;
	save();
}

void AyuSettings::setCloudSyncToken(const QString &val) {
	if (_cloudSyncToken.current() == val) return;
	_cloudSyncToken = val;
	save();
}

void AyuSettings::setCloudSyncLastSeq(int64 val) {
	if (_cloudSyncLastSeq.current() == val) return;
	_cloudSyncLastSeq = val;
	save();
}

void AyuSettings::setDeletedMark
"@
        $cpp = $cpp -replace "void AyuSettings::setDeletedMark", $setters

        $toJson = @"
		{"deletedMark", s._deletedMark.current()},
		{"cloudSyncEnabled", s._cloudSyncEnabled.current()},
		{"cloudSyncUrl", s._cloudSyncUrl.current()},
		{"cloudSyncToken", s._cloudSyncToken.current()},
		{"cloudSyncLastSeq", s._cloudSyncLastSeq.current()},
"@
        $cpp = $cpp -replace '\{"deletedMark", s\._deletedMark\.current\(\)\},', $toJson

        $fromJson = @"
	s._deletedMark = j.value("deletedMark", defaults._deletedMark.current());
	s._cloudSyncEnabled = j.value("cloudSyncEnabled", defaults._cloudSyncEnabled.current());
	s._cloudSyncUrl = j.value("cloudSyncUrl", defaults._cloudSyncUrl.current());
	s._cloudSyncToken = j.value("cloudSyncToken", defaults._cloudSyncToken.current());
	s._cloudSyncLastSeq = j.value("cloudSyncLastSeq", defaults._cloudSyncLastSeq.current());
"@
        $cpp = $cpp -replace 's\._deletedMark = j\.value\("deletedMark", defaults\._deletedMark\.current\(\)\);', $fromJson

        Set-Content -Path $SettingsCpp -Value $cpp -Encoding UTF8 -NoNewline
        Write-Host "Patched ayu_settings.cpp." -ForegroundColor Green
    }
}

# 6. Patch ayu_worker.cpp with 30s background Cloud Sync pull
$WorkerCpp = Join-Path $TargetDesktop "Telegram\SourceFiles\ayu\ayu_worker.cpp"
if (Test-Path $WorkerCpp) {
    $w = Get-Content $WorkerCpp -Raw
    if ($w -notmatch "gram_sync_bridge\.h") {
        $w = $w -replace '#include "ayu_settings\.h"', "#include `"ayu_settings.h`"`n#include `"ayu/features/gram_sync/gram_sync_bridge.h`"`n#include `"data/data_peer_id.h`""
        $syncLoop = @"
void runCloudSyncOnce() {
	if (!Core::IsAppLaunched() || !Core::App().domain().started() || Core::Quitting()) {
		return;
	}
	const auto &settings = AyuSettings::getInstance();
	if (!settings.cloudSyncEnabled()) {
		return;
	}
	const auto url = settings.cloudSyncUrl().trimmed().toStdString();
	const auto token = settings.cloudSyncToken().trimmed().toStdString();
	if (url.empty() || token.empty()) {
		return;
	}
	const auto sinceSeq = settings.cloudSyncLastSeq();
	for (const auto &[index, account] : Core::App().domain().accounts()) {
		if (!account) continue;
		if (const auto session = account->maybeSession()) {
			const auto userId = static_cast<long long>(session->userId().bare & PeerId::kChatTypeMask);
			crl::async([=] {
				Ayu::GramSync::SyncBridge bridge(url, token);
				const auto stats = bridge.pullIntoAyuDatabase(userId, sinceSeq);
				if (stats.ok && stats.nextSeq > sinceSeq) {
					crl::on_main([nextSeq = stats.nextSeq] {
						AyuSettings::getInstance().setCloudSyncLastSeq(nextSeq);
					});
				}
			});
			break;
		}
	}
}

base::Timer &cloudSyncTimer() {
	static base::Timer timer([] {
		runCloudSyncOnce();
	});
	return timer;
}

void initialize() {
	workerTimer().callEach(3000);
	cloudSyncTimer().callEach(30000);
	crl::on_main([] { runCloudSyncOnce(); });
}
"@
        $w = $w -replace 'void initialize\(\) \{\s*workerTimer\(\)\.callEach\(3000\);\s*\}', $syncLoop
        Set-Content -Path $WorkerCpp -Value $w -Encoding UTF8 -NoNewline
        Write-Host "Patched ayu_worker.cpp." -ForegroundColor Green
    }
}

# 7. Patch messages_storage.cpp to push locally-captured deletions
$StorageCpp = Join-Path $TargetDesktop "Telegram\SourceFiles\ayu\data\messages_storage.cpp"
if (Test-Path $StorageCpp) {
    $st = Get-Content $StorageCpp -Raw
    if ($st -notmatch "pushDeletedMessage") {
        $st = $st -replace '#include "ayu/data/ayu_database\.h"', "#include `"ayu/data/ayu_database.h`"`n#include `"ayu/ayu_settings.h`"`n#include `"ayu/features/gram_sync/gram_sync_bridge.h`""
        $pushHook = @"
	AyuDatabase::addDeletedMessage(message);

	const auto &settings = AyuSettings::getInstance();
	if (settings.cloudSyncEnabled()) {
		const auto url = settings.cloudSyncUrl().trimmed().toStdString();
		const auto token = settings.cloudSyncToken().trimmed().toStdString();
		if (!url.empty() && !token.empty()) {
			const auto chatId = message.dialogId;
			const auto msgId = message.messageId;
			const auto senderId = message.fromId;
			const auto text = message.text;
			const auto dateUnix = message.date;
			crl::async([=] {
				Ayu::GramSync::SyncBridge bridge(url, token);
				bridge.pushDeletedMessage(chatId, msgId, senderId, text, dateUnix);
			});
		}
	}
"@
        $st = $st -replace '	AyuDatabase::addDeletedMessage\(message\);', $pushHook
        Set-Content -Path $StorageCpp -Value $st -Encoding UTF8 -NoNewline
        Write-Host "Patched messages_storage.cpp." -ForegroundColor Green
    }
}

# 8. Patch settings_general.cpp with Nexogram Cloud Sync UI
$SettingsGenCpp = Join-Path $TargetDesktop "Telegram\SourceFiles\ayu\ui\settings\settings_general.cpp"
if (Test-Path $SettingsGenCpp) {
    $sg = Get-Content $SettingsGenCpp -Raw
    if ($sg -notmatch "BuildCloudSync") {
        $sg = $sg -replace '#include "ui/widgets/buttons\.h"', "#include `"ui/widgets/buttons.h`"`n#include `"ui/widgets/fields/input_field.h`"`n#include `"ayu/features/gram_sync/gram_sync_bridge.h`"`n#include `"data/data_peer_id.h`"`n#include `"main/main_session.h`""
        $uiBlock = @"
void ShowCloudSyncInputBox(
		const QString &title,
		const QString &placeholder,
		const QString &initialValue,
		bool isSecret,
		std::function<void(QString)> onSave) {
	if (const auto controller = Core::App().activeWindow()->sessionController()) {
		controller->show(Box([=](not_null<Ui::GenericBox*> box) {
			box->setTitle(rpl::single(title));
			const auto field = box->addRow(object_ptr<Ui::InputField>(
				box,
				st::defaultInputField,
				rpl::single(placeholder),
				initialValue));
			box->addButton(tr::lng_settings_save(), [=] {
				onSave(field->getLastText().trimmed());
				box->closeBox();
			});
			box->addButton(tr::lng_cancel(), [=] { box->closeBox(); });
		}));
	}
}

void BuildCloudSync(SectionBuilder &builder, AyuSectionBuilder &ayu) {
	builder.addSubsectionTitle(rpl::single(QString("Nexogram Cloud Sync")));
	auto *settings = &AyuSettings::getInstance();

	builder.addButton({
		.id = u"nexogram/cloudSyncEnabled"_q,
		.title = rpl::single(QString("Auto-Sync Deleted Messages")),
		.st = &st::settingsButtonNoIcon,
		.toggled = settings->cloudSyncEnabledValue(),
		.onClick = [=] {
			settings->setCloudSyncEnabled(!settings->cloudSyncEnabled());
		},
	});

	auto urlLabel = settings->cloudSyncUrlValue()
		| rpl::map([](const QString &v) { return v.isEmpty() ? QString("Not set") : v; });

	builder.addButton({
		.id = u"nexogram/cloudSyncUrl"_q,
		.title = rpl::single(QString("Sync Server URL")),
		.st = &st::settingsButtonNoIcon,
		.label = std::move(urlLabel),
		.onClick = [=] {
			ShowCloudSyncInputBox(
				QString("Sync Server URL"),
				QString("https://nexogram.onrender.com"),
				settings->cloudSyncUrl(),
				false,
				[=](const QString &val) { settings->setCloudSyncUrl(val); });
		},
	});

	auto tokenLabel = settings->cloudSyncTokenValue()
		| rpl::map([](const QString &v) { return v.isEmpty() ? QString("Not set") : QString("Configured"); });

	builder.addButton({
		.id = u"nexogram/cloudSyncToken"_q,
		.title = rpl::single(QString("Sync Auth Token")),
		.st = &st::settingsButtonNoIcon,
		.label = std::move(tokenLabel),
		.onClick = [=] {
			ShowCloudSyncInputBox(
				QString("Sync Auth Token"),
				QString("SYNC_AUTH_TOKEN"),
				settings->cloudSyncToken(),
				true,
				[=](const QString &val) { settings->setCloudSyncToken(val); });
		},
	});

	builder.addButton({
		.id = u"nexogram/cloudSyncNow"_q,
		.title = rpl::single(QString("Sync Now & Test Connection")),
		.st = &st::settingsButtonNoIcon,
		.onClick = [=] {
			const auto url = settings->cloudSyncUrl().trimmed().toStdString();
			const auto token = settings->cloudSyncToken().trimmed().toStdString();
			if (url.empty() || token.empty()) {
				Ui::Toast::Show("Set Server URL and Auth Token first");
				return;
			}
			const auto sinceSeq = settings->cloudSyncLastSeq();
			long long uid = 0;
			if (const auto controller = Core::App().activeWindow()->sessionController()) {
				uid = static_cast<long long>(controller->session().userId().bare & PeerId::kChatTypeMask);
			}
			crl::async([=] {
				Ayu::GramSync::SyncBridge bridge(url, token);
				const auto stats = bridge.pullIntoAyuDatabase(uid, sinceSeq);
				crl::on_main([=] {
					if (!stats.ok) {
						Ui::Toast::Show(QString::fromStdString("Sync error: " + stats.error));
					} else {
						if (stats.nextSeq > sinceSeq) {
							AyuSettings::getInstance().setCloudSyncLastSeq(stats.nextSeq);
						}
						Ui::Toast::Show(QString("Synced: +%1 deleted, +%2 edited")
							.arg(stats.pulledDeleted)
							.arg(stats.pulledEdited));
					}
				});
			});
		},
	});
}

const auto kMeta = BuildHelper({
"@
        $sg = $sg -replace 'const auto kMeta = BuildHelper\(\{', $uiBlock
        $sg = $sg -replace 'BuildQoLToggles\(builder, ayu\);', "BuildQoLToggles(builder, ayu);`n`tbuilder.addSkip();`n`tBuildCloudSync(builder, ayu);"
        Set-Content -Path $SettingsGenCpp -Value $sg -Encoding UTF8 -NoNewline
        Write-Host "Patched settings_general.cpp." -ForegroundColor Green
    }
}

Write-Host "Nexogram desktop overlay applied!" -ForegroundColor Cyan
