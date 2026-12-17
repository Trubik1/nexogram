// This is the source code of AyuGram for Desktop.
//
// We do not and cannot prevent the use of our code,
// but be respectful and credit the original author.
//
// Copyright @Radolyn, 2026
#include "ayu/ui/settings/settings_general.h"
#include <QtGui/QClipboard>
#include <QtGui/QGuiApplication>

#include "lang_auto.h"
#include "ayu/ayu_settings.h"
#include "ayu/ui/settings/ayu_builder.h"
#include "ayu/ui/settings/settings_ayu_utils.h"
#include "ayu/ui/settings/settings_main.h"
#include "base/platform/base_platform_info.h"
#include "core/application.h"
#include "lang/lang_text_entity.h"
#include "platform/platform_translate_provider.h"
#include "settings/settings_builder.h"
#include "settings/settings_common.h"
#include "styles/style_layers.h"
#include "styles/style_menu_icons.h"
#include "ui/widgets/labels.h"
#include "styles/style_settings.h"
#include "ui/boxes/single_choice_box.h"
#include "ui/toast/toast.h"
#include "ui/widgets/buttons.h"
#include "ui/widgets/checkbox.h"
#include "ui/widgets/fields/input_field.h"
#include "ui/widgets/fields/password_input.h"
#include <QtWidgets/QFileDialog>
#include "ayu/features/gram_sync/gram_sync_bridge.h"
#include "ayu/features/nexogram_utils.h"
#include "boxes/reactions_settings_box.h"
#include "data/data_message_reactions.h"
#include "data/data_session.h"
#include "data/data_peer_id.h"
#include "main/main_session.h"
#include "ui/wrap/vertical_layout.h"
#include "window/window_controller.h"
#include "window/window_session_controller.h"

namespace Settings {

using namespace Builder;
using namespace AyuBuilder;

namespace {

void BuildTranslator(SectionBuilder &builder, AyuSectionBuilder &ayu) {
	builder.addSubsectionTitle(tr::lng_translate_settings_subtitle());

	auto *settings = &AyuSettings::getInstance();

	const auto options = std::vector{
		std::pair(TranslationProvider::Telegram, QString("Telegram (только для пользователей премиум)")),
		std::pair(TranslationProvider::Google, QString("Google")),
		std::pair(TranslationProvider::Yandex, QString("Yandex")),
	};
	const auto nativeAvailable = Platform::IsTranslateProviderAvailable();
	auto availableOptions = options;
	if (nativeAvailable) {
		availableOptions.push_back(std::pair(
			TranslationProvider::Native,
			[] {
				if constexpr (Platform::IsMac()) {
					return QString("macOS");
				} else if constexpr (Platform::IsWindows()) {
					return QString("Windows");
				} else {
					return QString("Linux");
				}
			}()));
	}
	auto optionLabels = std::vector<QString>();
	optionLabels.reserve(availableOptions.size());
	for (const auto &option : availableOptions) {
		optionLabels.push_back(option.second);
	}

	const auto getIndex = [=](TranslationProvider val) {
		const auto i = ranges::find(
			availableOptions,
			val,
			&std::pair<TranslationProvider, QString>::first);
		return (i != end(availableOptions))
			? int(i - begin(availableOptions))
			: 0;
	};

	auto currentVal = AyuSettings::getInstance().translationProviderValue()
		| rpl::map(getIndex)
		| rpl::map([=](int val) { return availableOptions[val].second; });

	const auto button = builder.addButton({
		.id = u"ayu/translationProvider"_q,
		.title = tr::ayu_TranslationProvider(),
		.st = &st::settingsButtonNoIcon,
		.label = std::move(currentVal),
		.onClick = [=] {
			if (const auto controller = Core::App().activeWindow()->sessionController()) {
				controller->show(Box(
						[=](not_null<Ui::GenericBox*> box) {
							const auto save = [=](int index) {
								const auto option = availableOptions[index].first;
								AyuSettings::getInstance().setTranslationProvider(option);

								if constexpr (Platform::IsMac()) {
									if (option == TranslationProvider::Native) {
										controller->showToast(Ui::Toast::Config{
											.text = tr::lng_translate_settings_use_platform_mac_about(tr::now, tr::rich),
											.duration = 6 * crl::time(1000)
										});
									}
								}
							};
							SingleChoiceBox(box, {
								.title = tr::ayu_TranslationProvider(),
								.options = optionLabels,
								.initialSelection = getIndex(settings->translationProvider()),
								.callback = save,
							});
						}));
			}
		},
	});
	if (button) {
		ayu.addBetaBadge(button);
	}
}

void BuildShowPeerId(SectionBuilder &builder) {
	auto *settings = &AyuSettings::getInstance();

	const auto options = std::vector{
		QString(tr::ayu_SettingsShowID_Hide(tr::now)),
		QString("Telegram API"),
		QString("Bot API")
	};

	auto currentVal = AyuSettings::getInstance().showPeerIdValue()
		| rpl::map([=](PeerIdDisplay val) {
			return options[static_cast<int>(val)];
		});

	const auto controller = builder.controller();
	builder.addButton({
		.id = u"ayu/showPeerId"_q,
		.altIds = { u"ayu/showIdAndDc"_q },
		.title = tr::ayu_SettingsShowID(),
		.st = &st::settingsButtonNoIcon,
		.label = std::move(currentVal),
		.onClick = [=] {
			controller->show(Box(
				[=](not_null<Ui::GenericBox*> box) {
					const auto save = [=](int index) {
						AyuSettings::getInstance().setShowPeerId(
							static_cast<PeerIdDisplay>(index));
					};
					SingleChoiceBox(box, {
						.title = tr::ayu_SettingsShowID(),
						.options = options,
						.initialSelection = static_cast<int>(settings->showPeerId()),
						.callback = save,
					});
				}));
		},
	});
}

void BuildQoLToggles(SectionBuilder &builder, AyuSectionBuilder &ayu) {
	auto *settings = &AyuSettings::getInstance();

	BuildTranslator(builder, ayu);
	ayu.addSectionDivider();

	builder.addSubsectionTitle(tr::ayu_CategoryGeneral());

	const auto controller = builder.controller();
	ayu.addToggle({
		.id = u"ayu/disableStories"_q,
		.altIds = { u"ayu/hideStories"_q },
		.title = tr::ayu_DisableStories(),
		.getter = [=] { return settings->disableStories(); },
		.setter = [=](bool enabled) {
			AyuSettings::getInstance().setDisableStories(enabled);
			ShowRestartPrompt(controller);
		},
	});

	ayu.addSettingToggle({
		.id = u"ayu/disableOpenLinkWarning"_q,
		.title = tr::ayu_DisableOpenLinkWarning(),
		.getter = &AyuSettings::disableOpenLinkWarning,
		.setter = &AyuSettings::setDisableOpenLinkWarning,
	});

	ayu.addSettingToggle({
		.id = u"ayu/disableNotificationsDelay"_q,
		.title = tr::ayu_DisableNotificationsDelay(),
		.getter = &AyuSettings::disableNotificationsDelay,
		.setter = &AyuSettings::setDisableNotificationsDelay,
	});

	ayu.addSectionDivider();

	ayu.addSettingToggle({
		.id = u"ayu/improveLinkPreviews"_q,
		.title = tr::ayu_ImproveLinkPreviews(),
		.getter = &AyuSettings::improveLinkPreviews,
		.setter = &AyuSettings::setImproveLinkPreviews,
	});
	ayu.addCollapsibleToggle({
		.id = u"ayu/confirmations"_q,
		.title = tr::ayu_ConfirmationsTitle(),
		.checkboxes = {
			NestedEntry{
				tr::ayu_StickerConfirmation(tr::now),
				[] { return AyuSettings::getInstance().stickerConfirmation(); },
				[](bool v) { AyuSettings::getInstance().setStickerConfirmation(v); }
			},
			NestedEntry{
				tr::ayu_GIFConfirmation(tr::now),
				[] { return AyuSettings::getInstance().gifConfirmation(); },
				[](bool v) { AyuSettings::getInstance().setGifConfirmation(v); }
			},
			NestedEntry{
				tr::ayu_VoiceConfirmation(tr::now),
				[] { return AyuSettings::getInstance().voiceConfirmation(); },
				[](bool v) { AyuSettings::getInstance().setVoiceConfirmation(v); }
			},
			NestedEntry{
				tr::ayu_RoundConfirmation(tr::now),
				[] { return AyuSettings::getInstance().roundConfirmation(); },
				[](bool v) { AyuSettings::getInstance().setRoundConfirmation(v); }
			}
		},
		.toggledWhenAll = false,
	});
	ayu.addSettingToggle({
		.id = u"ayu/showMessageSeconds"_q,
		.altIds = { u"ayu/formatTimeWithSeconds"_q },
		.title = tr::ayu_SettingsShowMessageSeconds(),
		.getter = &AyuSettings::showMessageSeconds,
		.setter = &AyuSettings::setShowMessageSeconds,
	});

	BuildShowPeerId(builder);

	ayu.addSectionDivider();

	builder.addSubsectionTitle(rpl::single(QString("Webview")));

	ayu.addSettingToggle({
		.id = u"ayu/spoofWebviewAsAndroid"_q,
		.title = tr::ayu_SettingsSpoofWebviewAsAndroid(),
		.getter = &AyuSettings::spoofWebviewAsAndroid,
		.setter = &AyuSettings::setSpoofWebviewAsAndroid,
	});
}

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
			Q_UNUSED(isSecret);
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

	builder.addButton({
		.id = u"nexogram/mergePhoneDbs"_q,
		.title = rpl::single(QString("Объединить базы с телефонов (.db / .json)")),
		.st = &st::settingsButtonNoIcon,
		.onClick = [=] {
			const auto files = QFileDialog::getOpenFileNames(
				nullptr,
				QString("Выберите базы удалёнок с телефонов"),
				QString(),
				QString("AyuGram / Nexogram DB (*.db *.json);;All Files (*.*)"));
			if (files.isEmpty()) {
				return;
			}
			std::vector<std::string> paths;
			paths.reserve(files.size());
			for (const auto &f : files) {
				paths.push_back(f.toStdString());
			}
			long long uid = 0;
			if (const auto controller = Core::App().activeWindow()->sessionController()) {
				uid = static_cast<long long>(controller->session().userId().bare & PeerId::kChatTypeMask);
			}
			Ui::Toast::Show(QString("Анализирую %1 файл(ов)...").arg(files.size()));
			crl::async([=] {
				const auto preview = Ayu::GramSync::SyncBridge::previewExternalDatabases(paths, uid);
				crl::on_main([=] {
					if (!preview.ok) {
						Ui::Toast::Show(QString::fromStdString("Ошибка чтения: " + preview.error));
						return;
					}
					const auto url = settings->cloudSyncUrl().trimmed().toStdString();
					const auto token = settings->cloudSyncToken().trimmed().toStdString();
					const bool canCloud = !url.empty() && !token.empty();

					Core::App().activeWindow()->show(Box([=](not_null<Ui::GenericBox*> box) {
						box->setTitle(rpl::single(QString("Объединение баз удалёнок")));
						box->addRow(object_ptr<Ui::FlatLabel>(
							box,
							rpl::single(QString(
								"Выбрано файлов: %1\n"
								"Найдено всего: %2\n\n"
								"• Новых удалённых: +%3\n"
								"• Новых версий правок: +%4\n"
								"• Пропущено дубликатов: %5")
								.arg(preview.filesCount)
								.arg(preview.totalFound)
								.arg(preview.newDeleted)
								.arg(preview.newEdited)
								.arg(preview.skippedDuplicates)),
							st::boxLabel));

						auto pushCheck = canCloud
							? box->addRow(
								object_ptr<Ui::Checkbox>(
									box,
									QString("Отправить новые события в 24/7 Cloud"),
									true),
								style::margins(
									st::boxRowPadding.left(),
									12,
									st::boxRowPadding.right(),
									0))
							: nullptr;

						box->addButton(rpl::single(QString("Объединить сейчас")), [=] {
							const bool pushToCloud = pushCheck && pushCheck->checked();
							box->closeBox();
							Ui::Toast::Show(QString("Объединяю базы..."));
							crl::async([=] {
								Ayu::GramSync::SyncBridge bridge(url, token);
								const auto res = bridge.mergeExternalDatabases(paths, uid, pushToCloud);
								crl::on_main([=] {
									if (!res.ok) {
										Ui::Toast::Show(QString::fromStdString("Ошибка слияния: " + res.error));
									} else {
										Ui::Toast::Show(QString("Готово: +%1 удал., +%2 правок, дублей: %3")
											.arg(res.newDeleted)
											.arg(res.newEdited)
											.arg(res.skippedDuplicates));
									}
								});
							});
						});
						box->addButton(tr::lng_cancel(), [=] { box->closeBox(); });
					}));
				});
			});
		},
	});

	builder.addButton({
		.id = u"nexogram/exportDbJson"_q,
		.title = rpl::single(QString("Экспорт базы удалёнок (.json)")),
		.st = &st::settingsButtonNoIcon,
		.onClick = [=] {
			const auto outFile = QFileDialog::getSaveFileName(
				nullptr,
				QString("Сохранить базу удалёнок"),
				QString("nexogram_vault_backup.json"),
				QString("JSON Backup (*.json)"));
			if (outFile.isEmpty()) {
				return;
			}
			long long uid = 0;
			if (const auto controller = Core::App().activeWindow()->sessionController()) {
				uid = static_cast<long long>(controller->session().userId().bare & PeerId::kChatTypeMask);
			}
			crl::async([=] {
				int count = 0;
				std::string err;
				const bool ok = Ayu::GramSync::SyncBridge::exportLocalDatabaseToJson(
					outFile.toStdString(),
					uid,
					&count,
					&err);
				crl::on_main([=] {
					if (ok) {
						Ui::Toast::Show(QString("Экспортировано записей: %1").arg(count));
					} else {
						Ui::Toast::Show(QString::fromStdString("Ошибка экспорта: " + err));
					}
				});
			});
		},
	});
}

void BuildNexogramExtensions(SectionBuilder &builder, AyuSectionBuilder &ayu) {
	auto *settings = &AyuSettings::getInstance();

	builder.addSubsectionTitle(rpl::single(QString("Утилиты Nexogram")));

	ayu.addSettingToggle({
		.id = u"nexogram/autoCapitalize"_q,
		.title = rpl::single(QString("Первая буква заглавная при наборе")),
		.getter = &AyuSettings::autoCapitalize,
		.setter = &AyuSettings::setAutoCapitalize,
	});

	if (const auto controller = builder.controller()) {
		const auto favId = controller->session().data().reactions().favoriteId();
		auto curFav = favId.emoji();
		if (curFav.isEmpty()) curFav = favId.custom() ? u"✨"_q : u"❤️"_q;
		auto favLabel = std::make_shared<rpl::variable<QString>>(curFav);
		builder.addButton({
			.id = u"nexogram/quickReaction"_q,
			.title = rpl::single(QString("Быстрая реакция (все + Premium)")),
			.st = &st::settingsButtonNoIcon,
			.label = favLabel->value(),
			.onClick = [=] {
				controller->show(Box(ReactionsSettingsBox, controller));
			},
		});
	}

	auto whisperLabel = std::make_shared<rpl::variable<QString>>(
		Ayu::NexogramUtils::IsWhisperReady()
			? QString("Установлена (~32 МБ)")
			: QString("Не установлена"));
	builder.addButton({
		.id = u"nexogram/whisperModel"_q,
		.title = rpl::single(QString("Локальная расшифровка речи (Whisper)")),
		.st = &st::settingsButtonNoIcon,
		.label = whisperLabel->value(),
		.onClick = [=] {
			if (Ayu::NexogramUtils::IsWhisperReady()) {
				Ui::Toast::Show(QString("Модель Whisper уже установлена в tdata/models"));
				return;
			}
			*whisperLabel = QString("Загрузка...");
			Ui::Toast::Show(QString("Скачиваю Whisper tiny (~32 МБ) и CLI..."));
			crl::async([=] {
				QString err;
				const bool ok = Ayu::NexogramUtils::DownloadWhisperBlocking(&err);
				crl::on_main([=] {
					if (ok) {
						*whisperLabel = QString("Установлена (~32 МБ)");
						Ui::Toast::Show(QString("Whisper установлен! ПКМ по голосовому -> Расшифровать"));
					} else {
						*whisperLabel = QString("Ошибка загрузки");
						Ui::Toast::Show(QString("Ошибка: ") + err);
					}
				});
			});
		},
	});

	auto transLabel = settings->translationProviderValue()
		| rpl::map([](TranslationProvider p) {
			switch (p) {
			case TranslationProvider::Google: return QString("Google");
			case TranslationProvider::Yandex: return QString("Yandex");
			case TranslationProvider::Native: return QString("Системный");
			default: return QString("Telegram");
			}
		});
	builder.addButton({
		.id = u"nexogram/translationProvider"_q,
		.title = rpl::single(QString("Переводчик сообщений (без Premium)")),
		.st = &st::settingsButtonNoIcon,
		.label = std::move(transLabel),
		.onClick = [=] {
			const auto options = std::vector<QString>{
				QString("Google Translate"),
				QString("Yandex Translate"),
				QString("Telegram"),
			};
			const auto providers = std::vector<TranslationProvider>{
				TranslationProvider::Google,
				TranslationProvider::Yandex,
				TranslationProvider::Telegram,
			};
			int initIdx = 0;
			const auto cur = settings->translationProvider();
			for (int i = 0; i < static_cast<int>(providers.size()); ++i) {
				if (providers[i] == cur) { initIdx = i; break; }
			}
			Core::App().activeWindow()->show(Box([=](not_null<Ui::GenericBox*> box) {
				SingleChoiceBox(box, {
					.title = rpl::single(QString("Провайдер перевода")),
					.options = options,
					.initialSelection = initIdx,
					.callback = [=](int idx) {
						if (idx >= 0 && idx < static_cast<int>(providers.size())) {
							AyuSettings::getInstance().setTranslationProvider(providers[idx]);
							Ui::Toast::Show(QString("Провайдер перевода обновлён"));
						}
					},
				});
			}));
		},
	});

	builder.addButton({
		.id = u"nexogram/snippets"_q,
		.title = rpl::single(QString("Быстрые команды (.calc, /shrug, шаблоны)")),
		.st = &st::settingsButtonNoIcon,
		.onClick = [=] {
			Core::App().activeWindow()->show(Box([=](not_null<Ui::GenericBox*> box) {
				box->setTitle(rpl::single(QString("Быстрые команды и шаблоны")));
				box->addRow(object_ptr<Ui::FlatLabel>(
					box,
					rpl::single(QString("Встроенные: .calc 2+2*5, /shrug, /flip, /lenny\nДобавьте свою команду (например .gm -> Доброе утро!):")),
					st::boxLabel));
				const auto cmdField = box->addRow(object_ptr<Ui::InputField>(
					box,
					st::defaultInputField,
					rpl::single(QString("Команда (напр. .gm)")),
					QString()));
				const auto valField = box->addRow(object_ptr<Ui::InputField>(
					box,
					st::defaultInputField,
					rpl::single(QString("Текст замены")),
					QString()));
				box->addButton(rpl::single(QString("Сохранить")), [=] {
					const auto k = cmdField->getLastText().trimmed().toStdString();
					const auto v = valField->getLastText().toStdString();
					if (k.empty() || v.empty()) {
						Ui::Toast::Show(QString("Заполните оба поля"));
						return;
					}
					auto j = Ayu::NexogramUtils::LoadSnippets();
					j[k] = v;
					Ayu::NexogramUtils::SaveSnippets(j);
					Ui::Toast::Show(QString("Команда сохранена"));
					box->closeBox();
				});
				box->addButton(tr::lng_close(), [=] { box->closeBox(); });
			}));
		},
	});

	builder.addButton({
		.id = u"nexogram/importPlugin"_q,
		.title = rpl::single(QString("Импортировать .plugin (exteraGram)")),
		.st = &st::settingsButtonNoIcon,
		.onClick = [=] {
			const auto file = QFileDialog::getOpenFileName(
				nullptr,
				QString("Выберите файл плагина exteraGram"),
				QString(),
				QString("exteraGram Plugin (*.plugin *.py);;All Files (*.*)"));
			if (file.isEmpty()) return;
			QString summary;
			Ayu::NexogramUtils::ImportExteraPlugin(file, &summary);
			Ui::Toast::Show(summary);
		},
	});

	auto excludedLabel = std::make_shared<rpl::variable<QString>>(
		QString::number(settings->deletedExcludedPeerIds().size()));
	builder.addButton({
		.id = u"nexogram/excludedDeleted"_q,
		.title = rpl::single(QString("Чаты без сохранения удалёнок")),
		.st = &st::settingsButtonNoIcon,
		.label = excludedLabel->value(),
		.onClick = [=] {
			const auto ids = AyuSettings::getInstance().deletedExcludedPeerIds();
			*excludedLabel = QString::number(ids.size());
			if (ids.empty()) {
				Ui::Toast::Show(QString("Нет исключённых чатов (отключайте через ПКМ по чату -> AyuGram)"));
				return;
			}
			Core::App().activeWindow()->show(Box([=](not_null<Ui::GenericBox*> box) {
				box->setTitle(rpl::single(QString("Исключённые из удалёнок чаты")));
				for (const auto id : ids) {
					box->addRow(object_ptr<Ui::SettingsButton>(
						box,
						rpl::single(QString("Peer ID: %1 · Включить обратно").arg(id)),
						st::settingsButtonNoIcon))->setClickedCallback([=] {
							AyuSettings::getInstance().removeDeletedExcludedPeer(id);
							*excludedLabel = QString::number(
								AyuSettings::getInstance().deletedExcludedPeerIds().size());
							Ui::Toast::Show(QString("Удалёнки для %1 снова включены").arg(id));
							box->closeBox();
						});
				}
				box->addButton(tr::lng_close(), [=] { box->closeBox(); });
			}));
		},
	});

	ayu.addToggle({
		.id = u"nexogram/bypassNoForwards"_q,
		.title = rpl::single(QString("Обход запрета сохранения (No-Forwards)")),
		.getter = [] { return AyuSettings::getInstance().bypassNoForwards(); },
		.setter = [](bool val) { AyuSettings::getInstance().setBypassNoForwards(val); },
	});

	builder.addSkip();
	builder.addSubsectionTitle(rpl::single(QString("Скрытые чаты и мастер-пароль")));

	auto lockStatusLabel = std::make_shared<rpl::variable<QString>>(
		settings->hasChatLock()
			? QString("Задан (%1 чатов)").arg(settings->lockedPeerIds().size())
			: QString("Не задан"));

	builder.addButton({
		.id = u"nexogram/chatLockPassword"_q,
		.title = rpl::single(QString("Мастер-пароль скрытых чатов")),
		.st = &st::settingsButtonNoIcon,
		.label = lockStatusLabel->value(),
		.onClick = [=] {
			Core::App().activeWindow()->show(Box([=](not_null<Ui::GenericBox*> box) {
				box->setTitle(rpl::single(QString("Мастер-пароль скрытых чатов")));
				box->addRow(object_ptr<Ui::FlatLabel>(
					box,
					rpl::single(QString("Введите пароль, который вы будете вводить в строку Поиска чатов для показа скрытых чатов (хранится только SHA-256 хэш с солью):")),
					st::boxLabel));
				const auto passField = box->addRow(object_ptr<Ui::InputField>(
					box,
					st::defaultInputField,
					rpl::single(QString("Новый мастер-пароль"))));
				const auto confirmField = box->addRow(object_ptr<Ui::InputField>(
					box,
					st::defaultInputField,
					rpl::single(QString("Повторите пароль"))));
				box->addButton(rpl::single(QString("Сохранить")), [=] {
					const auto pass = passField->getLastText();
					const auto confirm = confirmField->getLastText();
					if (pass.size() < 3) {
						Ui::Toast::Show(QString("Пароль должен быть не короче 3 символов"));
						return;
					}
					if (pass != confirm) {
						Ui::Toast::Show(QString("Пароли не совпадают"));
						return;
					}
					const auto recoveryKey = Ayu::NexogramUtils::GenerateRecoveryKey();
					const auto passHash = Ayu::NexogramUtils::HashPasswordWithSalt(pass);
					const auto recHash = Ayu::NexogramUtils::HashPasswordWithSalt(recoveryKey);
					AyuSettings::getInstance().setChatLockHashes(passHash, recHash);
					*lockStatusLabel = QString("Задан (%1 чатов)")
						.arg(AyuSettings::getInstance().lockedPeerIds().size());
					box->closeBox();
					Core::App().activeWindow()->show(Box([=](not_null<Ui::GenericBox*> rbox) {
						rbox->setTitle(rpl::single(QString("Ключ восстановления (сохраните!)")));
						rbox->addRow(object_ptr<Ui::FlatLabel>(
							rbox,
							rpl::single(QString("Этот ключ показывается ОДИН РАЗ. Он нужен для сброса мастер-пароля, если вы его забудете:\n\n%1").arg(recoveryKey)),
							st::boxLabel));
						rbox->addButton(rpl::single(QString("Скопировать и закрыть")), [=] {
							QGuiApplication::clipboard()->setText(recoveryKey);
							Ui::Toast::Show(QString("Ключ скопирован в буфер обмена"));
							rbox->closeBox();
						});
					}));
				});
				if (AyuSettings::getInstance().hasChatLock()) {
					box->addLeftButton(rpl::single(QString("Удалить пароль")), [=] {
						AyuSettings::getInstance().clearChatLock();
						*lockStatusLabel = QString("Не задан");
						Ui::Toast::Show(QString("Мастер-пароль удалён, все чаты показаны"));
						box->closeBox();
					});
				}
				box->addButton(tr::lng_cancel(), [=] { box->closeBox(); });
			}));
		},
	});

	builder.addButton({
		.id = u"nexogram/chatLockReset"_q,
		.title = rpl::single(QString("Сбросить пароль по ключу восстановления")),
		.st = &st::settingsButtonNoIcon,
		.onClick = [=] {
			if (!AyuSettings::getInstance().hasChatLock()) {
				Ui::Toast::Show(QString("Мастер-пароль ещё не задан"));
				return;
			}
			Core::App().activeWindow()->show(Box([=](not_null<Ui::GenericBox*> box) {
				box->setTitle(rpl::single(QString("Сброс мастер-пароля")));
				const auto keyField = box->addRow(object_ptr<Ui::InputField>(
					box,
					st::defaultInputField,
					rpl::single(QString("Ключ NXG-XXXX-XXXX-XXXX"))));
				const auto newPassField = box->addRow(object_ptr<Ui::InputField>(
					box,
					st::defaultInputField,
					rpl::single(QString("Новый мастер-пароль"))));
				box->addButton(rpl::single(QString("Сбросить")), [=] {
					const auto key = keyField->getLastText().trimmed().toUpper();
					const auto newPass = newPassField->getLastText();
					if (!Ayu::NexogramUtils::VerifyPasswordHash(
							key,
							AyuSettings::getInstance().chatLockRecoveryHash())) {
						Ui::Toast::Show(QString("Неверный ключ восстановления"));
						return;
					}
					if (newPass.size() < 3) {
						Ui::Toast::Show(QString("Новый пароль должен быть не короче 3 символов"));
						return;
					}
					const auto newRec = Ayu::NexogramUtils::GenerateRecoveryKey();
					AyuSettings::getInstance().setChatLockHashes(
						Ayu::NexogramUtils::HashPasswordWithSalt(newPass),
						Ayu::NexogramUtils::HashPasswordWithSalt(newRec));
					QGuiApplication::clipboard()->setText(newRec);
					Ui::Toast::Show(QString("Пароль обновлён! Новый ключ восстановления скопирован: %1").arg(newRec));
					box->closeBox();
				});
				box->addButton(tr::lng_cancel(), [=] { box->closeBox(); });
			}));
		},
	});

	ayu.addToggle({
		.id = u"nexogram/lockArchive"_q,
		.title = rpl::single(QString("Скрывать Архив под пароль")),
		.getter = [] { return AyuSettings::getInstance().lockArchive(); },
		.setter = [](bool val) { AyuSettings::getInstance().setLockArchive(val); },
	});

	builder.addButton({
		.id = u"nexogram/lockNow"_q,
		.title = rpl::single(QString("Заблокировать скрытые чаты сейчас")),
		.st = &st::settingsButtonNoIcon,
		.onClick = [=] {
			if (!AyuSettings::getInstance().hasChatLock()) {
				Ui::Toast::Show(QString("Сначала задайте мастер-пароль"));
				return;
			}
			AyuSettings::getInstance().setChatLockUnlocked(false);
			Ui::Toast::Show(QString("Скрытые чаты снова скрыты"));
		},
	});
}

void BuildAiAnalysis(SectionBuilder &builder) {
	builder.addSubsectionTitle(rpl::single(QString("ИИ-анализ чатов")));
	auto *settings = &AyuSettings::getInstance();

	const auto providers = std::vector<std::pair<QString, QString>>{
		{ u"gemini"_q, QString("Google Gemini") },
		{ u"openai"_q, QString("OpenAI (ChatGPT)") },
		{ u"openrouter"_q, QString("OpenRouter") },
		{ u"groq"_q, QString("Groq") },
		{ u"deepseek"_q, QString("DeepSeek") },
		{ u"custom"_q, QString("Свой Base URL") },
	};

	auto providerLabel = settings->aiProviderValue()
		| rpl::map([providers](const QString &val) {
			for (const auto &p : providers) {
				if (p.first == val) return p.second;
			}
			return QString("Google Gemini");
		});

	builder.addButton({
		.id = u"nexogram/aiProvider"_q,
		.title = rpl::single(QString("Провайдер ИИ")),
		.st = &st::settingsButtonNoIcon,
		.label = std::move(providerLabel),
		.onClick = [=] {
			if (const auto controller = Core::App().activeWindow()->sessionController()) {
				controller->show(Box([=](not_null<Ui::GenericBox*> box) {
					auto labels = std::vector<QString>();
					int initIdx = 0;
					const auto cur = AyuSettings::getInstance().aiProvider();
					for (int i = 0; i < int(providers.size()); ++i) {
						labels.push_back(providers[i].second);
						if (providers[i].first == cur) initIdx = i;
					}
					SingleChoiceBox(box, {
						.title = rpl::single(QString("Провайдер ИИ")),
						.options = std::move(labels),
						.initialSelection = initIdx,
						.callback = [=](int idx) {
							if (idx >= 0 && idx < int(providers.size())) {
								AyuSettings::getInstance().setAiProvider(providers[idx].first);
							}
						},
					});
				}));
			}
		},
	});

	auto keyLabel = settings->aiApiKeyValue()
		| rpl::map([](const QString &v) {
			return v.trimmed().isEmpty() ? QString("Не задан") : QString("Задан (••••••••)");
		});

	builder.addButton({
		.id = u"nexogram/aiApiKey"_q,
		.title = rpl::single(QString("API-ключ")),
		.st = &st::settingsButtonNoIcon,
		.label = std::move(keyLabel),
		.onClick = [=] {
			ShowCloudSyncInputBox(
				QString("API-ключ ИИ"),
				QString("Вставьте ваш API-ключ..."),
				settings->aiApiKey(),
				true,
				[=](const QString &val) { settings->setAiApiKey(val); });
		},
	});

	auto modelLabel = settings->aiModelValue()
		| rpl::map([](const QString &v) {
			return v.trimmed().isEmpty() ? QString("По умолчанию") : v;
		});

	builder.addButton({
		.id = u"nexogram/aiModel"_q,
		.title = rpl::single(QString("Модель (опционально)")),
		.st = &st::settingsButtonNoIcon,
		.label = std::move(modelLabel),
		.onClick = [=] {
			ShowCloudSyncInputBox(
				QString("Модель ИИ"),
				QString("Например: gemini-2.5-flash или gpt-4o-mini"),
				settings->aiModel(),
				false,
				[=](const QString &val) { settings->setAiModel(val); });
		},
	});

	auto baseUrlLabel = settings->aiBaseUrlValue()
		| rpl::map([](const QString &v) {
			return v.trimmed().isEmpty() ? QString("Стандартный") : v;
		});

	builder.addButton({
		.id = u"nexogram/aiBaseUrl"_q,
		.title = rpl::single(QString("Base URL (для Custom)")),
		.st = &st::settingsButtonNoIcon,
		.label = std::move(baseUrlLabel),
		.onClick = [=] {
			ShowCloudSyncInputBox(
				QString("Custom Base URL"),
				QString("https://api.openai.com/v1"),
				settings->aiBaseUrl(),
				false,
				[=](const QString &val) { settings->setAiBaseUrl(val); });
		},
	});
}

const auto kMeta = BuildHelper({
	.id = AyuGeneral::Id(),
	.parentId = AyuMain::Id(),
	.title = &tr::ayu_CategoryGeneral,
	.icon = &st::menuIconShowAll,
}, [](SectionBuilder &builder) {
	auto ayu = AyuSectionBuilder(builder);

	builder.addSkip();
	BuildQoLToggles(builder, ayu);
	builder.addSkip();
	BuildCloudSync(builder, ayu);
	builder.addSkip();
	BuildAiAnalysis(builder);
	builder.addSkip();
});

const auto kUtilitiesMeta = BuildHelper({
	.id = AyuUtilities::Id(),
	.parentId = AyuMain::Id(),
	.title = &tr::ayu_CategoryGeneral,
	.icon = &st::menuIconManage,
}, [](SectionBuilder &builder) {
	auto ayu = AyuSectionBuilder(builder);

	builder.addSkip();
	BuildNexogramExtensions(builder, ayu);
	builder.addSkip();
});

} // namespace

rpl::producer<QString> AyuGeneral::title() {
	return tr::ayu_CategoryGeneral();
}

AyuGeneral::AyuGeneral(
	QWidget *parent,
	not_null<Window::SessionController*> controller)
: Section(parent, controller) {
	setupContent();
}

void AyuGeneral::setupContent() {
	const auto content = Ui::CreateChild<Ui::VerticalLayout>(this);
	build(content, kMeta.build);
	Ui::ResizeFitChild(this, content);
}

Type AyuGeneralId() {
	return AyuGeneral::Id();
}

// removed duplicate kUtilitiesMeta

rpl::producer<QString> AyuUtilities::title() {
	return rpl::single(QString("Утилиты"));
}

AyuUtilities::AyuUtilities(
	QWidget *parent,
	not_null<Window::SessionController*> controller)
: Section(parent, controller) {
	setupContent();
}

void AyuUtilities::setupContent() {
	const auto content = Ui::CreateChild<Ui::VerticalLayout>(this);
	build(content, kUtilitiesMeta.build);
	Ui::ResizeFitChild(this, content);
}

Type AyuUtilitiesId() {
	return AyuUtilities::Id();
}

} // namespace Settings
