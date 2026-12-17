/*
This file is part of Telegram Desktop,
the official desktop application for the Telegram messaging service.

For license and copyright information please follow this link:
https://github.com/telegramdesktop/tdesktop/blob/master/LEGAL
*/
#include "window/window_main_menu.h"

#include <QtCore/QBuffer>
#include <QtCore/QTimer>
#include <QtGui/QGuiApplication>
#include <QtGui/QScreen>
#include <QtWidgets/QFileDialog>
#include "ui/widgets/fields/input_field.h"

#include "apiwrap.h"
#include "base/event_filter.h"
#include "base/qt_signal_producer.h"
#include "boxes/about_box.h"
#include "core/update_channel.h"
#include "boxes/peer_list_controllers.h"
#include "boxes/premium_preview_box.h"
#include "calls/group/calls_group_common.h"
#include "calls/calls_box_controller.h"
#include "calls/calls_instance.h"
#include "core/application.h"
#include "core/click_handler_types.h"
#include "data/data_changes.h"
#include "data/data_document_media.h"
#include "data/data_folder.h"
#include "data/data_group_call.h"
#include "data/data_session.h"
#include "data/data_stories.h"
#include "data/data_user.h"
#include "info/info_memento.h"
#include "info/profile/info_profile_badge.h"
#include "settings/settings_common.h"
#include "info/profile/info_profile_emoji_status_panel.h"
#include "info/profile/info_profile_icon.h"
#include "info/stories/info_stories_widget.h"
#include "lang/lang_keys.h"
#include "main/main_account.h"
#include "main/main_domain.h"
#include "main/main_session.h"
#include "main/main_session_settings.h"
#include "mtproto/mtproto_config.h"
#include "settings/sections/settings_advanced.h"
#include "settings/sections/settings_calls.h"
#include "settings/sections/settings_information.h"
#include "storage/localstorage.h"
#include "storage/storage_account.h"
#include "support/support_templates.h"
#include "tde2e/tde2e_api.h"
#include "tde2e/tde2e_integration.h"
#include "ui/boxes/calendar_box.h"
#include "ui/boxes/confirm_box.h"
#include "ui/widgets/buttons.h"
#include <QtCore/QFile>
#include <QtCore/QLocale>
#include <QtGui/QWheelEvent>
#include <QtSvg/QSvgRenderer>
#include "ui/chat/chat_theme.h"
#include "ui/controls/swipe_handler.h"
#include "ui/controls/userpic_button.h"
#include "ui/effects/snowflakes.h"
#include "ui/effects/toggle_arrow.h"
#include "ui/painter.h"
#include "ui/text/text_options.h"
#include "ui/text/text_utilities.h"
#include "ui/ui_utility.h"
#include "ui/unread_badge_paint.h"
#include "ui/vertical_list.h"
#include "ui/widgets/menu/menu_add_action_callback_factory.h"
#include "ui/widgets/popup_menu.h"
#include "ui/widgets/scroll_area.h"
#include "ui/widgets/shadow.h"
#include "ui/wrap/slide_wrap.h"
#include "window/themes/window_theme.h"
#include "window/window_controller.h"
#include "window/window_main_menu_helpers.h"
#include "window/window_peer_menu.h"
#include "window/window_session_controller.h"
#include "styles/style_chat.h" // popupMenuExpandedSeparator
#include "styles/style_menu_icons.h"
#include "styles/style_settings.h"
#include "styles/style_window.h"
#include "styles/style_window_main_menu.h"

#include <QtGui/QWindow>
#include <QtGui/QScreen>

#include <QtGui/QGuiApplication>
#include <QtGui/QClipboard>

// AyuGram includes
#include "ayu/ayu_settings.h"
#include "ayu/features/gram_sync/gram_sync_bridge.h"
#include "ayu/libs/json.hpp"
#include "ayu/utils/telegram_helpers.h"
#include "boxes/abstract_box.h"
#include "styles/style_ayu_icons.h"
#include "lang_auto.h"
#include "ayu/ui/settings/settings_general.h"
#include "ayu/ui/settings/settings_main.h"
#include "styles/style_info.h"
#include "styles/style_settings.h"
#include "ui/toast/toast.h"
#include "ui/widgets/fields/input_field.h"
#include <QDateTime>


namespace Window {
namespace {

constexpr auto kPlayStatusLimit = 12;

[[nodiscard]] bool CanCheckSpecialEvent() {
	static const auto result = [] {
		const auto now = QDate::currentDate();
		return (now.month() == 12) || (now.month() == 1 && now.day() == 1);
	}();
	return result;
}

[[nodiscard]] bool CheckSpecialEvent() {
	const auto now = QDate::currentDate();
	return (now.month() == 12 && now.day() >= 24)
		|| (now.month() == 1 && now.day() == 1);
}

[[nodiscard]] rpl::producer<TextWithEntities> SetStatusLabel(
		not_null<Main::Session*> session) {
	return rpl::single(tr::link(QString("Настройки Nexogram")));
}

} // namespace

class MainMenu::ToggleAccountsButton final : public Ui::AbstractButton {
public:
	ToggleAccountsButton(QWidget *parent, not_null<Main::Account*> current);

	[[nodiscard]] int rightSkip() const {
		return _rightSkip.current();
	}
	[[nodiscard]] rpl::producer<int> rightSkipValue() const {
		return _rightSkip.value();
	}

private:
	void paintEvent(QPaintEvent *e) override;
	void paintUnreadBadge(Painter &p);

	void validateUnreadBadge();
	[[nodiscard]] QString computeUnreadBadge() const;

	const not_null<Main::Account*> _current;
	rpl::variable<int> _rightSkip = 0;
	Ui::Animations::Simple _toggledAnimation;
	bool _toggled = false;

	QString _unreadBadge;
	bool _unreadBadgeStale = false;

};

class MainMenu::ResetScaleButton final : public Ui::AbstractButton {
public:
	ResetScaleButton(QWidget *parent);

protected:
	void paintEvent(QPaintEvent *e) override;

	static constexpr auto kText = "100%";

};

MainMenu::ToggleAccountsButton::ToggleAccountsButton(
	QWidget *parent,
	not_null<Main::Account*> current)
: AbstractButton(parent)
, _current(current) {
	rpl::single(rpl::empty) | rpl::then(
		Core::App().unreadBadgeChanges()
	) | rpl::on_next([=] {
		_unreadBadgeStale = true;
		if (!_toggled) {
			validateUnreadBadge();
			update();
		}
	}, lifetime());

	auto &settings = Core::App().settings();
	if (Core::App().domain().accounts().size() < 2
		&& settings.mainMenuAccountsShown()) {
		settings.setMainMenuAccountsShown(false);
	}
	settings.mainMenuAccountsShownValue(
	) | rpl::filter([=](bool value) {
		return (_toggled != value);
	}) | rpl::on_next([=](bool value) {
		_toggled = value;
		_toggledAnimation.start(
			[=] { update(); },
			_toggled ? 0. : 1.,
			_toggled ? 1. : 0.,
			st::slideWrapDuration);
		validateUnreadBadge();
	}, lifetime());
	_toggledAnimation.stop();
}

void MainMenu::ToggleAccountsButton::paintEvent(QPaintEvent *e) {
	auto p = Painter(this);

	const auto path = Ui::ToggleUpDownArrowPath(
		0. + width() - st::mainMenuTogglePosition.x(),
		0. + height() - st::mainMenuTogglePosition.y(),
		st::mainMenuToggleSize,
		st::mainMenuToggleFourStrokes,
		_toggledAnimation.value(_toggled ? 1. : 0.));

	auto hq = PainterHighQualityEnabler(p);
	p.fillPath(path, st::windowSubTextFg);

	paintUnreadBadge(p);
}

void MainMenu::ToggleAccountsButton::paintUnreadBadge(Painter &p) {
	const auto progress = 1. - _toggledAnimation.value(_toggled ? 1. : 0.);
	if (!progress) {
		return;
	}
	validateUnreadBadge();
	if (_unreadBadge.isEmpty()) {
		return;
	}

	auto st = Settings::Badge::Style();
	const auto right = width()
		- st::mainMenuTogglePosition.x()
		- st::mainMenuToggleSize * 3;
	const auto top = height()
		- st::mainMenuTogglePosition.y()
		- st::mainMenuBadgeSize / 2;
	p.setOpacity(progress);
	Ui::PaintUnreadBadge(p, _unreadBadge, right, top, st);
}

void MainMenu::ToggleAccountsButton::validateUnreadBadge() {
	const auto base = st::mainMenuTogglePosition.x()
		+ 2 * st::mainMenuToggleSize;
	if (_toggled) {
		_rightSkip = base;
		return;
	} else if (!_unreadBadgeStale) {
		return;
	}
	_unreadBadge = computeUnreadBadge();

	auto skip = base;
	if (!_unreadBadge.isEmpty()) {
		const auto st = Settings::Badge::Style();
		skip += 2 * st::mainMenuToggleSize
			+ Ui::CountUnreadBadgeSize(_unreadBadge, st).width();
	}
	_rightSkip = skip;
}

QString MainMenu::ToggleAccountsButton::computeUnreadBadge() const {
	const auto state = OtherAccountsUnreadStateCurrent(_current);
	return state.allMuted
		? QString()
		: (state.count > 0)
		? Lang::FormatCountToShort(state.count).string
		: QString();
}

MainMenu::ResetScaleButton::ResetScaleButton(QWidget *parent)
: AbstractButton(parent) {
	const auto margin = st::mainMenuCloudButton.height
		- st::mainMenuCloudSize;
	const auto textWidth = st::mainMenuResetScaleFont->width(kText);
	const auto innerWidth = st::mainMenuResetScaleLeft
		+ textWidth
		+ st::mainMenuResetScaleRight;
	const auto width = margin + innerWidth;
	resize(width, st::mainMenuCloudButton.height);
}

void MainMenu::ResetScaleButton::paintEvent(QPaintEvent *e) {
	Painter p(this);

	const auto innerHeight = st::mainMenuCloudSize;
	const auto radius = innerHeight / 2;
	const auto margin = st::mainMenuCloudButton.height
		- st::mainMenuCloudSize;
	const auto textWidth = st::mainMenuResetScaleFont->width(kText);
	const auto innerWidth = st::mainMenuResetScaleLeft
		+ textWidth
		+ st::mainMenuResetScaleRight;
	const auto left = margin / 2;
	const auto top = margin / 2;
	p.setPen(Qt::NoPen);
	p.setBrush(st::mainMenuCloudBg);
	p.drawRoundedRect(left, top, innerWidth, innerHeight, radius, radius);

	st::settingsIconInterfaceScale.paint(
		p,
		left + st::mainMenuResetScaleIconLeft,
		top + ((innerHeight - st::settingsIconInterfaceScale.height()) / 2),
		width(),
		st::mainMenuCloudFg->c);

	p.setFont(st::mainMenuResetScaleFont);
	p.setPen(st::mainMenuCloudFg);
	p.drawText(
		left + st::mainMenuResetScaleLeft,
		top + st::mainMenuResetScaleTop + st::mainMenuResetScaleFont->ascent,
		kText);
}

MainMenu::MainMenu(
	QWidget *parent,
	not_null<SessionController*> controller)
: LayerWidget(parent)
, _controller(controller)
, _userpicButton(
	this,
	_controller->session().user(),
	st::mainMenuUserpic)
, _toggleAccounts(this, &controller->session().account())
, _setEmojiStatus(this, SetStatusLabel(&controller->session()))
, _emojiStatusPanel(std::make_unique<Info::Profile::EmojiStatusPanel>())
, _badge(std::make_unique<Info::Profile::Badge>(
	this,
	st::settingsInfoPeerBadge,
	&controller->session(),
	Info::Profile::BadgeContentForPeer(controller->session().user()),
	_emojiStatusPanel.get(),
	[=] { return controller->isGifPausedAtLeastFor(GifPauseReason::Layer); },
	kPlayStatusLimit,
	Info::Profile::BadgeType::Premium))
, _exteraBadge(std::make_unique<Info::Profile::Badge>(
	this,
	st::infoPeerBadge,
	&controller->session(),
	ExteraBadgeTypeFromPeer(controller->session().user()),
	nullptr,
	[=] { return controller->isGifPausedAtLeastFor(GifPauseReason::Layer); },
	0,
	Info::Profile::BadgeType::Extera | Info::Profile::BadgeType::ExteraSupporter | Info::Profile::BadgeType::ExteraCustom))
, _scroll(this, st::defaultSolidScroll)
, _inner(_scroll->setOwnedWidget(
	object_ptr<Ui::VerticalLayout>(_scroll.data())))
, _topShadowSkip(_inner->add(
	object_ptr<Ui::FixedHeightWidget>(_inner.get(), st::lineWidth)))
, _accounts(_inner->add(object_ptr<Ui::SlideWrap<Ui::VerticalLayout>>(
	_inner.get(),
	object_ptr<Ui::VerticalLayout>(_inner.get()))))
, _shadow(_inner->add(object_ptr<Ui::SlideWrap<Ui::PlainShadow>>(
	_inner.get(),
	object_ptr<Ui::PlainShadow>(_inner.get()))))
, _menu(_inner->add(
	object_ptr<Ui::VerticalLayout>(_inner.get()),
	{ 0, st::mainMenuSkip, 0, 0 }))
, _footer(_inner->add(object_ptr<Ui::RpWidget>(_inner.get())))
, _telegram(
	Ui::CreateChild<Ui::FlatLabel>(_footer.get(), st::mainMenuTelegramLabel))
, _version(AddVersionLabel(_footer)) {
	setAttribute(Qt::WA_OpaquePaintEvent);

	setupUserpicButton();
	setupAccountsToggle();
	setupSetEmojiStatus();
	setupAccounts();
	setupArchive();
	setupMenu();

	const auto shadow = Ui::CreateChild<Ui::PlainShadow>(this);
	widthValue(
	) | rpl::on_next([=](int width) {
		const auto line = st::lineWidth;
		shadow->setGeometry(0, st::mainMenuCoverHeight - line, width, line);
	}, shadow->lifetime());

	_nightThemeSwitch.setCallback([this] {
		if (!_nightThemeToggle) return;

		const auto nightMode = Window::Theme::IsNightMode();
		if (_nightThemeToggle->toggled() != nightMode) {
			Window::Theme::ToggleNightMode();
			Window::Theme::KeepApplied();
		}
	});

	_footer->heightValue(
	) | rpl::on_next([=] {
		_telegram->moveToLeft(st::mainMenuFooterLeft, _footer->height() - st::mainMenuTelegramBottom - _telegram->height());
		_version->moveToLeft(st::mainMenuFooterLeft, _footer->height() - st::mainMenuVersionBottom - _version->height());
	}, _footer->lifetime());

	rpl::combine(
		heightValue(),
		_inner->heightValue()
	) | rpl::on_next([=] {
		updateInnerControlsGeometry();
	}, _inner->lifetime());

	parentResized();

	_telegram->setText(u"Nexogram Desktop"_q);
	// The canary version is too long for the "Version {version}" form.
	_version->setMarkedText(
		tr::link(
			Core::BuildIsCanary
				? currentVersionShortText()
				: tr::lng_settings_current_version(
					tr::now,
					lt_version,
					currentVersionShortText()),
			1) // Link 1.
		.append(QChar(' '))
		.append(QChar(8211))
		.append(QChar(' '))
		.append(tr::link(tr::lng_menu_about(tr::now), 2))); // Link 2.
	_version->setLink(
		1,
		std::make_shared<UrlClickHandler>(Core::App().changelogLink()));
	_version->setLink(
		2,
		std::make_shared<LambdaClickHandler>([=] {
			controller->show(Box(AboutBox, controller));
		}));

	rpl::combine(
		_toggleAccounts->rightSkipValue(),
		rpl::single(rpl::empty) | rpl::then(_badge->updated()),
		rpl::single(rpl::empty) | rpl::then(_exteraBadge->updated())
	) | rpl::on_next([=] {
		moveBadge();
	}, lifetime());
	_badge->setPremiumClickCallback([=] {
		chooseEmojiStatus();
	});
	{
		const auto user = controller->session().user();
		const auto isCustomBadge = isCustomBadgePeer(getBareID(user));
		const auto isExtera = isExteraPeer(getBareID(user));
		const auto isSupporter = isSupporterPeer(getBareID(user));
		if (isExtera || isSupporter || isCustomBadge) {
			_exteraBadge->setPremiumClickCallback(badgeClickHandler(user));
		}
	}

	_controller->session().downloaderTaskFinished(
	) | rpl::on_next([=] {
		update();
	}, lifetime());

	initResetScaleButton();

	if (CanCheckSpecialEvent() && CheckSpecialEvent()) {
		const auto snowLifetime = lifetime().make_state<rpl::lifetime>();
		const auto rebuild = [=] {
			const auto snowRaw = Ui::CreateChild<Ui::RpWidget>(this);
			const auto snow = snowLifetime->make_state<Ui::Snowflakes>(
				[=](const QRect &r) { snowRaw->update(r); });
			snow->setBrush(QColor(230, 230, 230));
			_showFinished.value(
			) | rpl::on_next([=](bool shown) {
				snow->setPaused(!shown);
			}, snowRaw->lifetime());
			snowRaw->paintRequest(
			) | rpl::on_next([=](const QRect &r) {
				auto p = Painter(snowRaw);
				p.fillRect(r, st::mainMenuBg);
				drawName(p);
				snow->paint(p, snowRaw->rect());
			}, snowRaw->lifetime());
			widthValue(
			) | rpl::on_next([=](int width) {
				snowRaw->setGeometry(0, 0, width, st::mainMenuCoverHeight);
			}, snowRaw->lifetime());
			snowRaw->show();
			snowRaw->lower();
			snowRaw->setAttribute(Qt::WA_TransparentForMouseEvents);
			snowLifetime->add([=] { base::unique_qptr{ snowRaw }; });
		};
		Window::Theme::IsNightModeValue(
		) | rpl::on_next([=](bool isNightMode) {
			snowLifetime->destroy();
			if (isNightMode) {
				rebuild();
			}
		}, lifetime());
	}

	setupSwipe();
}

MainMenu::~MainMenu() = default;

void MainMenu::moveBadge() {
	const auto badgeWidth = _badge->widget()
		? _badge->widget()->width()
		: 0;
	const auto exteraBadgeWidth = _exteraBadge->widget()
		? _exteraBadge->widget()->width()
		: 0;
	if (!badgeWidth && !exteraBadgeWidth) {
		return;
	}
	const auto nameGap = badgeWidth ? st::semiboldFont->spacew : 0;
	const auto exteraGap = exteraBadgeWidth
		? st::infoVerifiedCheckPosition.x()
		: 0;
	const auto reserved = nameGap
		+ badgeWidth
		+ exteraGap
		+ exteraBadgeWidth;
	const auto available = width()
		- st::mainMenuCoverNameLeft
		- _toggleAccounts->rightSkip()
		- reserved;
	const auto nameLeft = st::mainMenuCoverNameLeft;
	const auto nameEnd = nameLeft
		+ std::min(_name.maxWidth(), available);
	if (_badge->widget()) {
		_badge->move(
			nameEnd + nameGap,
			st::mainMenuCoverNameTop,
			st::mainMenuCoverNameTop + st::semiboldFont->height);
	}
	if (_exteraBadge->widget()) {
		_exteraBadge->move(
			nameEnd + nameGap + badgeWidth,
			st::mainMenuCoverNameTop,
			st::mainMenuCoverNameTop + st::semiboldFont->height);
	}
}

void MainMenu::setupArchive() {
	using namespace Settings;

	const auto controller = _controller;
	const auto folder = [=] {
		return controller->session().data().folderLoaded(Data::Folder::kId);
	};
	const auto showArchive = [=](Qt::KeyboardModifiers modifiers) {
		if (const auto f = folder()) {
			if (modifiers & Qt::ControlModifier) {
				controller->showInNewWindow(Window::SeparateId(
					Window::SeparateType::Archive,
					&controller->session()));
			} else {
				controller->openFolder(f);
			}
			controller->window().hideSettingsAndLayer();
		}
	};
	const auto checkArchive = [=] {
		const auto f = folder();
		return f
			&& (!f->chatsList()->empty() || f->storiesCount() > 0)
			&& controller->session().settings().archiveInMainMenu();
	};

	const auto wrap = _menu->add(
		object_ptr<Ui::SlideWrap<Ui::VerticalLayout>>(
			_menu,
			object_ptr<Ui::VerticalLayout>(_menu)));
	const auto inner = wrap->entity();
	wrap->toggle(checkArchive(), anim::type::instant);

	const auto button = AddButtonWithIcon(
		inner,
		tr::lng_archived_name(),
		st::mainMenuButton,
		{ &st::menuIconArchiveOpen });
	inner->add(
		object_ptr<Ui::PlainShadow>(inner),
		{ 0, st::mainMenuSkip, 0, st::mainMenuSkip });
	button->setAcceptBoth(true);
	button->clicks(
	) | rpl::on_next([=](Qt::MouseButton which) {
		if (which == Qt::LeftButton) {
			showArchive(button->clickModifiers());
			return;
		} else if (which != Qt::RightButton) {
			return;
		}
		_contextMenu = base::make_unique_q<Ui::PopupMenu>(
			this,
			st::popupMenuExpandedSeparator);
		Window::FillDialogsEntryMenu(
			_controller,
			Dialogs::EntryState{
				.key = folder(),
				.section = Dialogs::EntryState::Section::ContextMenu,
			},
			Ui::Menu::CreateAddActionCallback(_contextMenu));
		_contextMenu->popup(QCursor::pos());
	}, button->lifetime());

	const auto now = folder();
	auto folderValue = now
		? (rpl::single(now) | rpl::type_erased)
		: controller->session().data().chatsListChanges(
		) | rpl::filter([](Data::Folder *folder) {
			return folder && (folder->id() == Data::Folder::kId);
		}) | rpl::take(1);

	using namespace Settings;
	Badge::AddUnread(button, rpl::single(rpl::empty) | rpl::then(std::move(
		folderValue
	) | rpl::map([=](not_null<Data::Folder*> folder) {
		return folder->owner().chatsList(folder)->unreadStateChanges();
	}) | rpl::flatten_latest() | rpl::to_empty) | rpl::map([=] {
		const auto loaded = folder();
		const auto state = loaded
			? loaded->chatListBadgesState()
			: Dialogs::BadgesState();
		return Badge::UnreadBadge{ state.unreadCounter, true };
	}));

	rpl::merge(
		controller->session().data().chatsListChanges(
		) | rpl::filter([](Data::Folder *folder) {
			return folder && (folder->id() == Data::Folder::kId);
		}) | rpl::to_empty,
		controller->session().data().stories().sourcesChanged(
			Data::StorySourcesList::Hidden
		)
	) | rpl::on_next([=] {
		const auto isArchiveVisible = checkArchive();
		wrap->toggle(isArchiveVisible, anim::type::normal);
		if (!isArchiveVisible) {
			_contextMenu = nullptr;
		}
		update();
	}, lifetime());
}

void MainMenu::setupUserpicButton() {
	_userpicButton->setClickedCallback([=] { toggleAccounts(); });
	_userpicButton->show();
}

void MainMenu::toggleAccounts() {
	auto &settings = Core::App().settings();
	const auto shown = !settings.mainMenuAccountsShown();
	settings.setMainMenuAccountsShown(shown);
	Core::App().saveSettingsDelayed();
}

void MainMenu::setupAccounts() {
	const auto inner = _accounts->entity();

	inner->add(object_ptr<Ui::FixedHeightWidget>(inner, st::mainMenuSkip));
	auto events = Settings::SetupAccounts(inner, _controller);
	inner->add(object_ptr<Ui::FixedHeightWidget>(inner, st::mainMenuSkip));

	std::move(
		events.closeRequests
	) | rpl::on_next([=] {
		closeLayer();
	}, inner->lifetime());

	_accounts->toggleOn(Core::App().settings().mainMenuAccountsShownValue());
	_accounts->finishAnimating();

	_shadow->setDuration(0)->toggleOn(_accounts->shownValue());
}

void MainMenu::setupAccountsToggle() {
	_toggleAccounts->show();
	_toggleAccounts->setAcceptBoth();
	_toggleAccounts->addClickHandler([=](Qt::MouseButton button) {
		if (button == Qt::LeftButton) {
			toggleAccounts();
		}
	});
}

void MainMenu::setupSetEmojiStatus() {
	_setEmojiStatus->overrideLinkClickHandler([=] {
		_controller->showSettings(Settings::AyuMain::Id());
	});
}

void MainMenu::parentResized() {
	resize(st::mainMenuWidth, parentWidget()->height());
}

void MainMenu::showFinished() {
	_showFinished = true;

	_controller->checkHighlightControl(
		u"main-menu/emoji-status"_q,
		_setEmojiStatus,
		Settings::SubsectionTitleHighlight());
	_controller->checkHighlightControl(
		u"main-menu/night-mode"_q,
		_nightThemeToggle);
}

void MainMenu::setupMenu() {
	using namespace Settings;

	const auto &settings = AyuSettings::getInstance();

	const auto controller = _controller;
	const auto addAction = [&](
			rpl::producer<QString> text,
			IconDescriptor &&descriptor) {
		return AddButtonWithIcon(
			_menu,
			std::move(text),
			st::mainMenuButton,
			std::move(descriptor));
	};
	if (!_controller->session().supportMode()) {
		if (settings.showMyProfileInDrawer())
		_menu->add(
			CreateButtonWithIcon(
				_menu,
				tr::lng_menu_my_profile(),
				st::mainMenuButton,
				{ &st::menuIconProfile })
		)->setClickedCallback([=] {
			controller->showSection(
				Info::Stories::Make(controller->session().user()));
		});

		if (settings.showBotsInDrawer())
		SetupMenuBots(_menu, controller);

		if (settings.showMyProfileInDrawer() || settings.showBotsInDrawer())
		_menu->add(
			object_ptr<Ui::PlainShadow>(_menu),
			{ 0, st::mainMenuSkip, 0, st::mainMenuSkip });

		if (settings.showNewGroupInDrawer())
		AddMyChannelsBox(addAction(
			tr::lng_create_group_title(),
			{ &st::menuIconGroups }
		), controller, true)->addClickHandler([=](Qt::MouseButton which) {
			if (which == Qt::LeftButton) {
				controller->showNewGroup();
			}
		});

		if (settings.showNewChannelInDrawer())
		AddMyChannelsBox(addAction(
			tr::lng_create_channel_title(),
			{ &st::menuIconChannel }
		), controller, false)->addClickHandler([=](Qt::MouseButton which) {
			if (which == Qt::LeftButton) {
				controller->showNewChannel();
			}
		});

		if (settings.showContactsInDrawer())
		addAction(
			tr::lng_menu_contacts(),
			{ &st::menuIconUserShow }
		)->setClickedCallback([=] {
			controller->show(PrepareContactsBox(controller));
		});
		if (settings.showCallsInDrawer())
		addAction(
			tr::lng_menu_calls(),
			{ &st::menuIconPhone }
		)->setClickedCallback([=] {
			::Calls::ShowCallsBox(controller);
		});
		if (settings.showSavedMessagesInDrawer())
		addAction(
			tr::lng_saved_messages(),
			{ &st::menuIconSavedMessages }
		)->setClickedCallback([=] {
			controller->showPeerHistory(controller->session().user());
		});

		if (settings.showLReadToggleInDrawer()) {
			addAction(
				tr::ayu_LReadMessages(),
				{&st::ayuLReadMenuIcon}
			)->setClickedCallback([=]() mutable
			{
				auto &ghost = AyuSettings::ghost(&controller->session());
				const auto prev = ghost.sendReadMessages();
				ghost.setSendReadMessages(false);

				const auto chats = controller->session().data().chatsList();
				MarkAsReadChatList(chats);

				ghost.setSendReadMessages(prev);
			});
		}

		if (settings.showSReadToggleInDrawer()) {
			auto callback = [=](Fn<void()> &&close) mutable {
				auto &ghost = AyuSettings::ghost(&controller->session());
				const auto prev = ghost.sendReadMessages();
				ghost.setSendReadMessages(true);

				auto chats = controller->session().data().chatsList();
				MarkAsReadChatList(chats);

				// slight delay for forums to send packets
				dispatchToMainThread(crl::guard(controller, [=] {
					auto &ghost = AyuSettings::ghost(&controller->session());
					ghost.setSendReadMessages(prev);
				}), 200);
				close();
			};

			addAction(
				tr::ayu_SReadMessages(),
				{&st::ayuSReadMenuIcon}
			)->setClickedCallback([=]
			{
				auto box = Ui::MakeConfirmBox({
					.text = tr::ayu_ReadConfirmationBoxQuestion(),
					.confirmed = callback,
					.confirmText = tr::ayu_ReadConfirmationBoxActionText()
				});
				Ui::show(std::move(box));
			});
		}
	} else {
		addAction(
			tr::lng_profile_add_contact(),
			{ &st::menuIconProfile }
		)->setClickedCallback([=] {
			controller->showAddContact();
		});
		addAction(
			rpl::single(u"Fix chats order"_q),
			{ &st::menuIconPin }
		)->toggleOn(rpl::single(
			_controller->session().settings().supportFixChatsOrder()
		))->toggledChanges(
		) | rpl::on_next([=](bool fix) {
			_controller->session().settings().setSupportFixChatsOrder(fix);
			_controller->session().saveSettings();
		}, _menu->lifetime());
		addAction(
			rpl::single(u"Reload templates"_q),
			{ &st::menuIconRestore }
		)->setClickedCallback([=] {
			_controller->session().supportTemplates().reload();
		});
	}
	addAction(
		tr::lng_menu_settings(),
		{ &st::menuIconSettings }
	)->setClickedCallback([=] {
		controller->showSettings();
	});

	if (settings.showGhostToggleInDrawer()) {
		auto ghostActiveChanges = AyuSettings::getInstance().useGlobalGhostModeValue()
			| rpl::map([controller = _controller](bool) {
				return AyuSettings::ghost(&controller->session()).ghostModeActiveValue();
			})
			| rpl::flatten_latest();

		const auto ghostModeToggle = addAction(
			tr::ayu_GhostModeToggle(),
			{&st::ayuGhostIcon}
		)->toggleOn(std::move(ghostActiveChanges));

		ghostModeToggle->toggledChanges(
		) | rpl::on_next(
			[controller = _controller](bool ghostMode)
			{
				auto &ghost = AyuSettings::ghost(&controller->session());
				ghost.setGhostModeEnabled(ghostMode);
			},
			ghostModeToggle->lifetime());
	}

	if (settings.showStreamerToggleInDrawer()) {
		const auto streamerModeToggle = addAction(
			tr::ayu_StreamerModeToggle(),
			{&st::ayuStreamerModeMenuIcon}
		)->toggleOn(AyuSettings::getInstance().streamerModeValue());

		streamerModeToggle->toggledChanges(
		) | rpl::on_next(
			[=](bool enabled)
			{
				AyuSettings::getInstance().setStreamerMode(enabled);
			},
			streamerModeToggle->lifetime());
	}

	addAction(
		rpl::single(QString("Вход в онлайн по расписанию")),
		{ &st::menuIconRestore }
	)->setClickedCallback([=] {
		const auto url = AyuSettings::getInstance().cloudSyncUrl().trimmed().toStdString();
		const auto token = AyuSettings::getInstance().cloudSyncToken().trimmed().toStdString();
		if (url.empty() || token.empty()) {
			Ui::Toast::Show(QString("Сначала укажите Server URL и Auth Token в Настройках Nexogram"));
			return;
		}
		controller->show(Box([=](not_null<Ui::GenericBox*> box) {
			box->setWidth(440);
			box->setTitle(rpl::single(QString("Вход в онлайн по расписанию")));

			const auto now = QDateTime::currentDateTime().addSecs(300);
			auto selectedDate = std::make_shared<QDate>(now.date());
			auto selectedHour = std::make_shared<int>(now.time().hour());
			auto selectedMin = std::make_shared<int>(now.time().minute());
			auto durIsMinutes = std::make_shared<bool>(false);
			auto selectedDurVal = std::make_shared<int>(15);

			const auto formatDateLabel = [=](const QDate &d) {
				const auto loc = QLocale(QLocale::Russian);
				const auto s = (d.year() == QDate::currentDate().year())
					? loc.toString(d, u"d MMMM"_q)
					: loc.toString(d, u"d MMMM yyyy"_q);
				return QString("Дата входа: %1 (выбрать дату)").arg(s);
			};

			auto dateText = std::make_shared<rpl::variable<QString>>(
				formatDateLabel(*selectedDate));
			const auto dateBtn = box->addRow(object_ptr<Ui::SettingsButton>(
				box,
				dateText->value(),
				st::settingsButtonNoIcon));
			dateBtn->setClickedCallback([=] {
				controller->show(Box<Ui::CalendarBox>(Ui::CalendarBoxArgs{
					.month = *selectedDate,
					.highlighted = *selectedDate,
					.callback = [=](QDate d, Fn<void()> close) {
						*selectedDate = d;
						*dateText = formatDateLabel(d);
						close();
					},
					.minDate = QDate::currentDate(),
				}));
			});

			class WheelColumn final : public Ui::RpWidget {
			public:
				WheelColumn(
					QWidget *parent,
					int minVal,
					int maxVal,
					int initial,
					bool zeroPad,
					QString suffix,
					Fn<void(int)> onChange)
				: Ui::RpWidget(parent)
				, _min(minVal)
				, _max(maxVal)
				, _val(std::clamp(initial, minVal, maxVal))
				, _zeroPad(zeroPad)
				, _suffix(std::move(suffix))
				, _onChange(std::move(onChange)) {
					setFixedHeight(190);
					setCursor(style::cur_pointer);
				}

				void setRange(int minVal, int maxVal, int val) {
					_min = minVal;
					_max = maxVal;
					_val = std::clamp(val, _min, _max);
					_scrollAnim.stop();
					_animOffset = 0.;
					if (_onChange) _onChange(_val);
					update();
				}

				void setSuffix(QString s) {
					_suffix = std::move(s);
					update();
				}

			protected:
				void paintEvent(QPaintEvent *e) override {
					Painter p(this);
					PainterHighQualityEnabler hq(p);
					const int rowH = 38;
					const int cy = height() / 2;
					p.setPen(Qt::NoPen);
					p.setBrush(st::windowBgOver);
					p.drawRoundedRect(
						QRectF(4, cy - rowH / 2, width() - 8, rowH),
						10,
						10);

					const double dy = _animOffset * _scrollAnim.value(0.);
					const int span = _max - _min + 1;
					for (int offset = -2; offset <= 2; ++offset) {
						int v = _val + offset;
						while (v < _min) v += span;
						while (v > _max) v -= span;
						const QString txt = (_zeroPad
							? QString("%1").arg(v, 2, 10, QLatin1Char('0'))
							: QString::number(v)) + _suffix;
						const QRectF r(0, cy + offset * rowH + dy - rowH / 2.0, width(), rowH);
						if (offset == 0) {
							QFont f = font();
							f.setPixelSize(22);
							f.setWeight(QFont::Bold);
							p.setFont(f);
							p.setPen(st::windowFg);
						} else {
							QFont f = font();
							f.setPixelSize(std::abs(offset) == 1 ? 15 : 12);
							p.setFont(f);
							auto c = st::windowSubTextFg->c;
							c.setAlphaF(std::abs(offset) == 1 ? 0.72 : 0.35);
							p.setPen(c);
						}
						p.drawText(r, Qt::AlignCenter, txt);
					}
				}

				void wheelEvent(QWheelEvent *e) override {
					const int delta = e->angleDelta().y();
					if (delta != 0) {
						step(delta > 0 ? -1 : 1);
					}
					e->accept();
				}

				void mousePressEvent(QMouseEvent *e) override {
					if (e->button() == Qt::LeftButton) {
						const int rowH = 38;
						const int offset = int(std::floor((e->pos().y() - (height() / 2.0 - rowH / 2.0)) / rowH));
						if (offset != 0) {
							step(offset);
						}
					}
				}

			private:
				void step(int delta) {
					const int span = _max - _min + 1;
					int v = _val + delta;
					while (v < _min) v += span;
					while (v > _max) v -= span;
					_val = v;
					_animOffset = std::clamp(delta, -2, 2) * 38.0;
					_scrollAnim.start(
						[=] { update(); },
						1.0,
						0.0,
						160,
						anim::easeOutCubic);
					if (_onChange) _onChange(_val);
					update();
				}

				int _min;
				int _max;
				int _val;
				bool _zeroPad;
				QString _suffix;
				Fn<void(int)> _onChange;
				Ui::Animations::Simple _scrollAnim;
				double _animOffset = 0.;
			};

			auto alwaysOnVar = std::make_shared<rpl::variable<bool>>(false);
			const auto alwaysOnBtn = box->addRow(object_ptr<Ui::SettingsButton>(
				box,
				rpl::single(QString("Онлайн 24/7 (через сервер)")),
				st::settingsButtonNoIcon));
			alwaysOnBtn->toggleOn(alwaysOnVar->value());
			crl::async([url, token, guard = crl::guard(alwaysOnBtn, [=](bool enabled) {
				*alwaysOnVar = enabled;
			})]() mutable {
				Ayu::GramSync::SyncBridge b(url, token);
				const bool en = b.getAlwaysOnline();
				crl::on_main([guard, en]() mutable { guard(en); });
			});
			alwaysOnBtn->toggledValue(
			) | rpl::filter([=](bool enabled) {
				return enabled != alwaysOnVar->current();
			}) | rpl::on_next([=](bool enabled) {
				*alwaysOnVar = enabled;
				crl::async([url, token, enabled] {
					Ayu::GramSync::SyncBridge b(url, token);
					b.setAlwaysOnline(enabled);
				});
			}, alwaysOnBtn->lifetime());

			const auto fakeNotifBtn = box->addRow(object_ptr<Ui::SettingsButton>(
				box,
				rpl::single(QString("🔔 Искусственное уведомление (ПК + Web)")),
				st::settingsButtonNoIcon));
			fakeNotifBtn->addClickHandler([=] {
				controller->show(Box([=](not_null<Ui::GenericBox*> fbox) {
					fbox->setTitle(rpl::single(QString("Искусственное уведомление")));
					const auto nameField = fbox->addRow(object_ptr<Ui::InputField>(
						fbox,
						st::defaultInputField,
						rpl::single(QString("Имя отправителя (например, Мама)")),
						QString()));
					const auto textField = fbox->addRow(object_ptr<Ui::InputField>(
						fbox,
						st::defaultInputField,
						rpl::single(QString("Текст сообщения")),
						QString()));
					const auto delayField = fbox->addRow(object_ptr<Ui::InputField>(
						fbox,
						st::defaultInputField,
						rpl::single(QString("Через сколько минут (или ЧЧ:ММ)")),
						QString("1")));
					auto avatarB64 = std::make_shared<QString>();
					const auto avaBtn = fbox->addRow(object_ptr<Ui::SettingsButton>(
						fbox,
						rpl::single(QString("Выбрать аватарку...")),
						st::settingsButtonNoIcon));
					avaBtn->addClickHandler([=] {
						const auto path = QFileDialog::getOpenFileName(
							fbox.get(),
							QString("Выберите аватарку"),
							QString(),
							QString("Images (*.png *.jpg *.jpeg *.webp)"));
						if (path.isEmpty()) return;
						QImage img(path);
						if (!img.isNull()) {
							const auto scaled = img.scaled(128, 128, Qt::KeepAspectRatioByExpanding, Qt::SmoothTransformation);
							QByteArray ba;
							QBuffer buf(&ba);
							buf.open(QIODevice::WriteOnly);
							scaled.save(&buf, "JPEG", 85);
							*avatarB64 = QString("data:image/jpeg;base64,") + QString::fromLatin1(ba.toBase64());
							Ui::Toast::Show(QString("Аватарка выбрана"));
						}
					});
					fbox->addButton(rpl::single(QString("Запланировать")), [=] {
						const auto sName = nameField->getLastText().trimmed();
						const auto sText = textField->getLastText().trimmed();
						const auto sWhen = delayField->getLastText().trimmed();
						if (sName.isEmpty() || sText.isEmpty()) {
							Ui::Toast::Show(QString("Введите имя и текст"));
							return;
						}
						qint64 triggerUnix = QDateTime::currentSecsSinceEpoch() + 60;
						if (sWhen.contains(':')) {
							const auto t = QTime::fromString(sWhen, "HH:mm");
							if (t.isValid()) {
								QDateTime dt(QDate::currentDate(), t);
								if (dt.toSecsSinceEpoch() <= QDateTime::currentSecsSinceEpoch()) {
									dt = dt.addDays(1);
								}
								triggerUnix = dt.toSecsSinceEpoch();
							}
						} else {
							bool ok = false;
							const int mins = sWhen.toInt(&ok);
							if (ok && mins >= 0) {
								triggerUnix = QDateTime::currentSecsSinceEpoch() + mins * 60;
							}
						}
						nlohmann::json payload;
						payload["sender_name"] = sName.toStdString();
						payload["text"] = sText.toStdString();
						payload["avatar_base64"] = avatarB64->toStdString();
						payload["trigger_at_unix"] = static_cast<int64_t>(triggerUnix);
						const auto body = payload.dump();
						crl::async([url, token, body, guard = crl::guard(fbox, [=](bool ok) {
							if (ok) {
								Ui::Toast::Show(QString("Уведомление запланировано"));
								fbox->closeBox();
							} else {
								Ui::Toast::Show(QString("Ошибка отправки на сервер"));
							}
						})]() mutable {
							Ayu::GramSync::SyncBridge b(url, token);
							const bool ok = b.createFakeNotification(body);
							crl::on_main([guard, ok]() mutable { guard(ok); });
						});
					});
					fbox->addButton(tr::lng_cancel(), [=] { fbox->closeBox(); });
				}));
			});

			const auto headersRow = box->addRow(object_ptr<Ui::RpWidget>(box));
			headersRow->resize(390, 24);
			const auto hLbl = Ui::CreateChild<Ui::FlatLabel>(headersRow, rpl::single(QString("Часы")), st::defaultFlatLabel);
			const auto mLbl = Ui::CreateChild<Ui::FlatLabel>(headersRow, rpl::single(QString("Минуты")), st::defaultFlatLabel);
			const auto dLbl = Ui::CreateChild<Ui::FlatLabel>(headersRow, rpl::single(QString("Время захода")), st::defaultFlatLabel);
			headersRow->sizeValue() | rpl::on_next([=](QSize s) {
				const int w3 = std::max(90, (s.width() - 16) / 3);
				hLbl->setGeometry(0, 2, w3, 20);
				mLbl->setGeometry(w3 + 8, 2, w3, 20);
				dLbl->setGeometry((w3 + 8) * 2, 2, s.width() - (w3 + 8) * 2, 20);
			}, headersRow->lifetime());

			const auto wheelsRow = box->addRow(object_ptr<Ui::RpWidget>(box));
			wheelsRow->resize(390, 196);
			const auto hourWheel = Ui::CreateChild<WheelColumn>(
				wheelsRow,
				0,
				23,
				*selectedHour,
				true,
				QString(),
				[=](int v) { *selectedHour = v; });
			const auto minWheel = Ui::CreateChild<WheelColumn>(
				wheelsRow,
				0,
				59,
				*selectedMin,
				true,
				QString(),
				[=](int v) { *selectedMin = v; });
			const auto durWheel = Ui::CreateChild<WheelColumn>(
				wheelsRow,
				5,
				60,
				*selectedDurVal,
				false,
				QString(" сек"),
				[=](int v) { *selectedDurVal = v; });
			wheelsRow->sizeValue() | rpl::on_next([=](QSize s) {
				const int w3 = std::max(90, (s.width() - 16) / 3);
				hourWheel->setGeometry(0, 3, w3, 190);
				minWheel->setGeometry(w3 + 8, 3, w3, 190);
				durWheel->setGeometry((w3 + 8) * 2, 3, s.width() - (w3 + 8) * 2, 190);
			}, wheelsRow->lifetime());

			auto unitText = std::make_shared<rpl::variable<QString>>(
				QString("Единица: Секунды (переключить на Мин)"));
			const auto unitBtn = box->addRow(object_ptr<Ui::SettingsButton>(
				box,
				unitText->value(),
				st::settingsButtonNoIcon));
			unitBtn->setClickedCallback([=] {
				*durIsMinutes = !(*durIsMinutes);
				if (*durIsMinutes) {
					*unitText = QString("Единица: Минуты (переключить на Сек)");
					durWheel->setSuffix(QString(" мин"));
					durWheel->setRange(1, 30, 5);
				} else {
					*unitText = QString("Единица: Секунды (переключить на Мин)");
					durWheel->setSuffix(QString(" сек"));
					durWheel->setRange(5, 60, 15);
				}
			});

			const auto listLayout = box->verticalLayout()->add(
				object_ptr<Ui::VerticalLayout>(box));

			const auto historyPath = cWorkingDir() + u"tdata/nexogram_online_history.json"_q;
			const auto loadHistory = [=]() -> nlohmann::json {
				QFile f(historyPath);
				if (f.open(QIODevice::ReadOnly)) {
					auto j = nlohmann::json::parse(f.readAll().toStdString(), nullptr, false);
					if (j.is_array()) return j;
				}
				return nlohmann::json::array();
			};
			const auto saveHistory = [=](const nlohmann::json &arr) {
				QFile f(historyPath);
				if (f.open(QIODevice::WriteOnly | QIODevice::Truncate)) {
					f.write(QByteArray::fromStdString(arr.dump(2)));
				}
			};

			auto refreshTasks = std::make_shared<Fn<void()>>();
			*refreshTasks = [=] {
				while (listLayout->count() > 0) {
					delete listLayout->widgetAt(0);
				}
				crl::async([=] {
					Ayu::GramSync::SyncBridge bridge(url, token);
					const auto raw = bridge.listScheduledOnlineJson();
					crl::on_main(crl::guard(box, [=] {
						auto localHist = loadHistory();
						const auto nowSec = QDateTime::currentSecsSinceEpoch();
						auto parsed = nlohmann::json::parse(raw, nullptr, false);
						std::set<int64_t> seenTs;
						if (!parsed.is_discarded() && parsed.contains("tasks") && parsed["tasks"].is_array()) {
							for (const auto &t : parsed["tasks"]) {
								const auto id = t.value("id", 0LL);
								const auto ts = t.value("execute_at_unix", 0LL);
								const auto dur = t.value("duration_sec", 15LL);
								const auto status = t.value("status", std::string("pending"));
								seenTs.insert(ts);
								const auto dtStr = QDateTime::fromSecsSinceEpoch(ts).toString("dd.MM HH:mm");
								const QString durStr = (dur >= 60 && dur % 60 == 0)
									? QString("%1 мин").arg(dur / 60)
									: QString("%1 сек").arg(dur);
								if (status == "pending") {
									const auto row = listLayout->add(
										object_ptr<Ui::SettingsButton>(
											listLayout,
											rpl::single(QString("Ожидает · %1 (%2) · Отменить").arg(dtStr, durStr)),
											st::settingsButtonNoIcon));
									row->setClickedCallback([=] {
										crl::async([=] {
											Ayu::GramSync::SyncBridge b(url, token);
											const bool ok = b.deleteScheduledOnline(id);
											crl::on_main(crl::guard(box, [=] {
												if (ok) {
													Ui::Toast::Show(QString("Таймер отменён"));
													(*refreshTasks)();
												}
											}));
										});
									});
								} else {
									listLayout->add(object_ptr<Ui::SettingsButton>(
										listLayout,
										rpl::single(QString("Выполнен · %1 (%2)").arg(dtStr, durStr)),
										st::settingsButtonNoIcon));
								}
							}
						}
						for (auto &item : localHist) {
							const auto ts = item.value("execute_at_unix", 0LL);
							if (seenTs.contains(ts)) continue;
							const auto dur = item.value("duration_sec", 15LL);
							const auto dtStr = QDateTime::fromSecsSinceEpoch(ts).toString("dd.MM HH:mm");
							const QString durStr = (dur >= 60 && dur % 60 == 0)
								? QString("%1 мин").arg(dur / 60)
								: QString("%1 сек").arg(dur);
							const QString stLabel = (ts + dur <= nowSec)
								? QString("История · %1 (%2)").arg(dtStr, durStr)
								: QString("Локально · %1 (%2)").arg(dtStr, durStr);
							listLayout->add(object_ptr<Ui::SettingsButton>(
								listLayout,
								rpl::single(stLabel),
								st::settingsButtonNoIcon));
						}
						listLayout->resizeToWidth(box->width());
					}));
				});
			};
			(*refreshTasks)();

			box->addButton(rpl::single(QString("Запланировать")), [=] {
				const QDateTime dt(*selectedDate, QTime(*selectedHour, *selectedMin, 0));
				const int dur = (*durIsMinutes) ? (*selectedDurVal * 60) : (*selectedDurVal);
				const int64_t execAt = dt.toSecsSinceEpoch();
				crl::async([=] {
					Ayu::GramSync::SyncBridge bridge(url, token);
					std::string err;
					const bool ok = bridge.scheduleOnline(execAt, dur, "Manual schedule", &err);
					crl::on_main(crl::guard(box, [=] {
						if (ok) {
							auto hist = loadHistory();
							hist.push_back({
								{"execute_at_unix", execAt},
								{"duration_sec", dur},
							});
							if (hist.size() > 30) {
								hist.erase(hist.begin());
							}
							saveHistory(hist);
							Ui::Toast::Show(QString("Запланировано на %1").arg(dt.toString("dd.MM HH:mm")));
							(*refreshTasks)();
						} else {
							Ui::Toast::Show(QString::fromStdString("Ошибка: " + err));
						}
					}));
				});
			});
			box->addButton(tr::lng_close(), [=] { box->closeBox(); });
		}));
	});

	auto cloudStatusText = std::make_shared<rpl::variable<QString>>(
		AyuSettings::getInstance().cloudSyncUrl().trimmed().isEmpty()
			? QString("24/7 Cloud · Не настроен")
			: (AyuSettings::getInstance().cloudSyncToken().trimmed().isEmpty()
				? QString("24/7 Cloud · Нет токена")
				: QString("24/7 Cloud · Проверка...")));
	const auto cloudBtn = addAction(
		cloudStatusText->value(),
		{ &st::menuIconIpAddress }
	);
	const auto cloudOnline = std::make_shared<bool>(false);
	const auto cloudDot = Ui::CreateChild<Ui::RpWidget>(cloudBtn);
	cloudDot->setAttribute(Qt::WA_TransparentForMouseEvents);
	cloudDot->resize(22, 22);
	cloudBtn->sizeValue() | rpl::on_next([=](QSize size) {
		cloudDot->move(
			size.width() - cloudDot->width() - 16,
			(size.height() - cloudDot->height()) / 2);
	}, cloudDot->lifetime());
	cloudDot->paintRequest() | rpl::on_next([=](QRect clip) {
		Painter p(cloudDot);
		PainterHighQualityEnabler hq(p);
		const bool ok = *cloudOnline;
		const QString cloudFill = ok ? u"#5B8DEF"_q : u"#6E7681"_q;
		const QString badgeFill = ok ? u"#30D158"_q : u"#FF453A"_q;
		const QString badgePath = ok
			? u"M12 22C10.1144 22 9.17157 22 8.58579 21.4142C8 20.8284 8 19.8856 8 18C8 16.1144 8 15.1716 8.58579 14.5858C9.17157 14 10.1144 14 12 14C13.8856 14 14.8284 14 15.4142 14.5858C16 15.1716 16 16.1144 16 18C16 19.8856 16 20.8284 15.4142 21.4142C14.8284 22 13.8856 22 12 22ZM14.2492 17.1381C14.5095 16.8777 14.5095 16.4556 14.2492 16.1953C13.9888 15.9349 13.5667 15.9349 13.3064 16.1953L11.1111 18.3905L10.6936 17.973C10.4333 17.7127 10.0112 17.7127 9.75082 17.973C9.49047 18.2334 9.49047 18.6555 9.75082 18.9158L10.6397 19.8047C10.9001 20.0651 11.3222 20.0651 11.5825 19.8047L14.2492 17.1381Z"_q
			: u"M12 22C10.1144 22 9.17157 22 8.58579 21.4142C8 20.8284 8 19.8856 8 18C8 16.1144 8 15.1716 8.58579 14.5858C9.17157 14 10.1144 14 12 14C13.8856 14 14.8284 14 15.4142 14.5858C16 15.1716 16 16.1144 16 18C16 19.8856 16 20.8284 15.4142 21.4142C14.8284 22 13.8856 22 12 22ZM10.6936 15.7508C10.4333 15.4905 10.0112 15.4905 9.75082 15.7508C9.49047 16.0112 9.49047 16.4333 9.75082 16.6936L11.0572 18L9.75082 19.3064C9.49047 19.5667 9.49047 19.9888 9.75082 20.2492C10.0112 20.5095 10.4333 20.5095 10.6936 20.2492L12 18.9428L13.3064 20.2492C13.5667 20.5095 13.9888 20.5095 14.2492 20.2492C14.5095 19.9888 14.5095 19.5667 14.2492 19.3064L12.9428 18L14.2492 16.6936C14.5095 16.4333 14.5095 16.0112 14.2492 15.7508C13.9888 15.4905 13.5667 15.4905 13.3064 15.7508L12 17.0572L10.6936 15.7508Z"_q;
		const QString cloudPath = u"M6.50001 18L6.50001 17.9105C6.49991 17.0449 6.49981 16.2512 6.58661 15.6056C6.6822 14.8946 6.90709 14.1432 7.52514 13.5251C8.14319 12.9071 8.89464 12.6822 9.6056 12.5866C10.2512 12.4998 11.0449 12.4999 11.9105 12.5H12.0895C12.9551 12.4999 13.7488 12.4998 14.3944 12.5866C15.1054 12.6822 15.8568 12.9071 16.4749 13.5251C17.0929 14.1432 17.3178 14.8946 17.4134 15.6056C17.4989 16.2417 17.5001 17.0215 17.5 17.8722C20.0726 17.3221 22 15.0599 22 12.3529C22 9.88113 20.393 7.78024 18.1551 7.01498C17.8371 4.19371 15.4159 2 12.4762 2C9.32028 2 6.7619 4.52827 6.7619 7.64706C6.7619 8.33687 6.88706 8.9978 7.11616 9.60887C6.8475 9.55673 6.56983 9.52941 6.28571 9.52941C3.91878 9.52941 2 11.4256 2 13.7647C2 16.1038 3.91878 18 6.28571 18L6.50001 18Z"_q;
		const QString svg = QString(
			"<svg xmlns='http://www.w3.org/2000/svg' viewBox='0 0 24 24'>"
			"<path fill='%1' d='%2'/>"
			"<path fill='%3' fill-rule='evenodd' clip-rule='evenodd' d='%4'/>"
			"</svg>").arg(cloudFill, cloudPath, badgeFill, badgePath);
		QSvgRenderer renderer(svg.toUtf8());
		renderer.render(&p, QRectF(0, 0, cloudDot->width(), cloudDot->height()));
	}, cloudDot->lifetime());

	const auto refreshCloudStatus = [=] {
		const auto urlQ = AyuSettings::getInstance().cloudSyncUrl().trimmed();
		const auto tokenQ = AyuSettings::getInstance().cloudSyncToken().trimmed();
		if (urlQ.isEmpty()) {
			*cloudOnline = false;
			*cloudStatusText = QString("24/7 Cloud · Не настроен");
			cloudDot->update();
			return;
		}
		if (tokenQ.isEmpty()) {
			*cloudOnline = false;
			*cloudStatusText = QString("24/7 Cloud · Нет токена");
			cloudDot->update();
			return;
		}
		if (_cloudHealthInFlight) {
			return;
		}
		_cloudHealthInFlight = true;
		if (!_cloudBridge || _cloudBridgeUrl != urlQ || _cloudBridgeToken != tokenQ) {
			_cloudBridgeUrl = urlQ;
			_cloudBridgeToken = tokenQ;
			_cloudBridge = std::make_shared<Ayu::GramSync::SyncBridge>(
				urlQ.toStdString(),
				tokenQ.toStdString());
		}
		const auto bridge = _cloudBridge;
		crl::async([=] {
			const auto raw = bridge->checkHealthJson();
			crl::on_main(crl::guard(this, [=] {
				_cloudHealthInFlight = false;
				auto parsed = nlohmann::json::parse(raw, nullptr, false);
				if (!parsed.is_discarded() && parsed.value("status", std::string()) == "ok") {
					const bool authOk = parsed.value("auth_ok", false);
					const bool tg = parsed.value("tg_connected", false);
					if (!authOk) {
						*cloudOnline = false;
						*cloudStatusText = QString("24/7 Cloud · Неверный токен");
					} else {
						*cloudOnline = tg;
						*cloudStatusText = tg
							? QString("24/7 Cloud · Онлайн")
							: QString("24/7 Cloud · Оффлайн");
					}
				} else {
					*cloudOnline = false;
					*cloudStatusText = QString("24/7 Cloud · Ошибка");
				}
				cloudDot->update();
			}));
		});
	};

	auto trackerTickCount = std::make_shared<int>(0);
	auto lastSeenTrackerEventId = std::make_shared<int64_t>(-1);
	refreshCloudStatus();
	static bool s_initialCloudPullDone = false;
	if (!s_initialCloudPullDone
		&& AyuSettings::getInstance().cloudSyncEnabled()
		&& !AyuSettings::getInstance().cloudSyncUrl().trimmed().isEmpty()
		&& !AyuSettings::getInstance().cloudSyncToken().trimmed().isEmpty()) {
		s_initialCloudPullDone = true;
		const auto pullUrl = AyuSettings::getInstance().cloudSyncUrl().trimmed().toStdString();
		const auto pullToken = AyuSettings::getInstance().cloudSyncToken().trimmed().toStdString();
		const auto pullUserId = static_cast<long long>(_controller->session().userId().bare);
		const auto pullSinceSeq = AyuSettings::getInstance().cloudSyncLastSeq();
		crl::async([=] {
			Ayu::GramSync::SyncBridge pullBridge(pullUrl, pullToken);
			const auto stats = pullBridge.pullIntoAyuDatabase(pullUserId, pullSinceSeq);
			if (stats.ok && stats.nextSeq > pullSinceSeq) {
				crl::on_main([nextSeq = stats.nextSeq] {
					AyuSettings::getInstance().setCloudSyncLastSeq(nextSeq);
				});
			}
			const auto excluded = pullBridge.listExcludedChats();
			if (!excluded.empty()) {
				crl::on_main([excluded] {
					auto &s = AyuSettings::getInstance();
					for (const auto cid : excluded) {
						s.addDeletedExcludedPeer(static_cast<int64>(cid));
					}
				});
			}
		});
	}
	_cloudHealthTimer.setCallback([=] {
		refreshCloudStatus();
		const int tickNow = ++(*trackerTickCount);
		if (tickNow % 2 == 0 && *cloudOnline && _cloudBridge) {
			const auto b = _cloudBridge;
			crl::async([=] {
				const auto raw = b->listFakeNotificationsJson();
				crl::on_main(crl::guard(this, [=] {
					auto j = nlohmann::json::parse(raw, nullptr, false);
					if (j.is_discarded() || !j.contains("items") || !j["items"].is_array()) return;
					const auto nowUnix = QDateTime::currentSecsSinceEpoch();
					for (const auto &n : j["items"]) {
						const bool firedDesktop = n.value("fired_desktop", false);
						const int64_t trig = n.value("trigger_at_unix", 0LL);
						const int64_t nid = n.value("id", 0LL);
						if (!firedDesktop && trig > 0 && trig <= nowUnix && nid > 0) {
							const auto sName = QString::fromStdString(n.value("sender_name", std::string()));
							const auto sText = QString::fromStdString(n.value("text", std::string()));
							const auto sAva = QString::fromStdString(n.value("avatar_base64", std::string()));
							crl::async([b, nid] { b->ackFakeNotification(nid, "desktop"); });

							auto *popup = new QWidget(nullptr, Qt::Tool | Qt::FramelessWindowHint | Qt::WindowStaysOnTopHint);
							popup->setAttribute(Qt::WA_DeleteOnClose, true);
							popup->setAttribute(Qt::WA_TranslucentBackground, true);
							popup->setFixedSize(330, 82);
							if (const auto scr = QGuiApplication::primaryScreen()) {
								const auto ag = scr->availableGeometry();
								popup->move(ag.right() - 346, ag.bottom() - 98);
							}
							class PopupPaint final : public QWidget {
							public:
								PopupPaint(QWidget *p, QString nm, QString tx, QImage av)
								: QWidget(p), _name(std::move(nm)), _text(std::move(tx)), _ava(std::move(av)) {}
							protected:
								void paintEvent(QPaintEvent *) override {
									QPainter p(this);
									p.setRenderHint(QPainter::Antialiasing, true);
									p.setPen(QPen(QColor(255, 255, 255, 35), 1));
									p.setBrush(QColor(24, 32, 46, 245));
									p.drawRoundedRect(rect().adjusted(1, 1, -1, -1), 14, 14);
									if (!_ava.isNull()) {
										QPainterPath path;
										path.addEllipse(14, 17, 48, 48);
										p.save();
										p.setClipPath(path);
										p.drawImage(QRect(14, 17, 48, 48), _ava);
										p.restore();
									} else {
										p.setPen(Qt::NoPen);
										p.setBrush(QColor(10, 149, 255));
										p.drawEllipse(14, 17, 48, 48);
										p.setPen(Qt::white);
										QFont ff = p.font();
										ff.setPixelSize(18);
										ff.setBold(true);
										p.setFont(ff);
										p.drawText(QRect(14, 17, 48, 48), Qt::AlignCenter, _name.left(1).toUpper());
									}
									p.setPen(QColor(255, 255, 255));
									QFont nf = p.font();
									nf.setPixelSize(14);
									nf.setBold(true);
									p.setFont(nf);
									p.drawText(QRect(74, 16, 240, 20), Qt::AlignLeft | Qt::AlignVCenter, _name);
									p.setPen(QColor(195, 210, 230));
									nf.setPixelSize(12);
									nf.setBold(false);
									p.setFont(nf);
									p.drawText(QRect(74, 38, 240, 32), Qt::TextWordWrap, _text);
								}
								void mousePressEvent(QMouseEvent *) override {
									if (parentWidget()) parentWidget()->close();
								}
								QString _name, _text;
								QImage _ava;
							};
							QImage avaImg;
							const int comma = sAva.indexOf(',');
							if (comma != -1) {
								avaImg.loadFromData(QByteArray::fromBase64(sAva.mid(comma + 1).toLatin1()));
							}
							auto *innerP = new PopupPaint(popup, sName, sText, avaImg);
							innerP->setGeometry(popup->rect());
							popup->show();
							QTimer::singleShot(6500, popup, &QWidget::close);
						}
					}
				}));
			});
		}
		if (tickNow % 5 == 0 && *cloudOnline && _cloudBridge) {
			const auto b = _cloudBridge;
			crl::async([=] {
				const auto raw = b->listOnlineTrackerJson(0);
				crl::on_main(crl::guard(this, [=] {
					auto j = nlohmann::json::parse(raw, nullptr, false);
					if (j.is_discarded() || !j.contains("events") || !j["events"].is_array() || j["events"].empty()) {
						return;
					}
					const auto &top = j["events"][0];
					const int64_t evId = top.value("id", 0LL);
					if (*lastSeenTrackerEventId < 0) {
						*lastSeenTrackerEventId = evId;
						return;
					}
					if (evId > *lastSeenTrackerEventId) {
						*lastSeenTrackerEventId = evId;
						if (top.value("status", std::string()) == "online") {
							const auto uid = top.value("user_id", 0LL);
							QString who = QString::number(uid);
							if (j.contains("tracked") && j["tracked"].is_array()) {
								for (const auto &t : j["tracked"]) {
									if (t.value("user_id", 0LL) == uid) {
										const auto lbl = QString::fromStdString(t.value("label", std::string()));
										if (!lbl.isEmpty()) who = lbl;
										break;
									}
								}
							}
							Ui::Toast::Show(QString("%1 зашёл(ла) в сеть").arg(who));
						}
					}
				}));
			});
		}
	});
	_cloudHealthTimer.callEach(3000);

	cloudBtn->setClickedCallback([=] {
		if (AyuSettings::getInstance().cloudSyncUrl().trimmed().isEmpty()) {
			controller->showSettings(Settings::AyuGeneral::Id());
			return;
		}
		refreshCloudStatus();
	});
}

void MainMenu::resizeEvent(QResizeEvent *e) {
	_inner->resizeToWidth(width());
	updateControlsGeometry();
}

void MainMenu::updateControlsGeometry() {
	_userpicButton->moveToLeft(
		st::mainMenuUserpicLeft,
		st::mainMenuUserpicTop);
	if (_resetScaleButton) {
		_resetScaleButton->moveToRight(0, 0);
	}
	_setEmojiStatus->moveToLeft(
		st::mainMenuCoverStatusLeft,
		st::mainMenuCoverStatusTop,
		width());
	_toggleAccounts->setGeometry(
		0,
		st::mainMenuCoverNameTop,
		width(),
		st::mainMenuCoverHeight - st::mainMenuCoverNameTop);
	// Allow cover shadow over the scrolled content.
	const auto top = st::mainMenuCoverHeight - st::lineWidth;
	_scroll->setGeometry(0, top, width(), height() - top);
	updateInnerControlsGeometry();
}

void MainMenu::updateInnerControlsGeometry() {
	const auto contentHeight = _accounts->height()
		+ _shadow->height()
		+ st::mainMenuSkip
		+ _menu->height();
	const auto available = height() - st::mainMenuCoverHeight - contentHeight;
	const auto footerHeight = std::max(
		available,
		st::mainMenuFooterHeightMin);
	if (_footer->height() != footerHeight) {
		_footer->resize(_footer->width(), footerHeight);
	}
}

void MainMenu::chooseEmojiStatus() {
	if (_controller->showFrozenError()) {
		return;
	} else if (const auto widget = _badge->widget()) {
		setupEmojiStatusDismiss();
		_emojiStatusPanel->show(_controller, widget, _badge->sizeTag());
	} else {
		ShowPremiumPreviewBox(_controller, PremiumFeature::EmojiStatus);
	}
}

void MainMenu::setupEmojiStatusDismiss() {
	if (_emojiStatusDismissSetup) {
		return;
	}
	_emojiStatusDismissSetup = true;

	base::install_event_filter(this, parentWidget(), [=](
			not_null<QEvent*> e) {
		if (e->type() != QEvent::MouseButtonPress
			|| !_emojiStatusPanel->shown()) {
			return base::EventFilterResult::Continue;
		}
		_emojiStatusPanel->hideAnimated();
		return base::EventFilterResult::Cancel;
	});
}

bool MainMenu::eventHook(QEvent *event) {
	const auto type = event->type();
	if (type == QEvent::TouchBegin
		|| type == QEvent::TouchUpdate
		|| type == QEvent::TouchEnd
		|| type == QEvent::TouchCancel) {
		QGuiApplication::sendEvent(_inner, event);
	}
	return RpWidget::eventHook(event);
}

void MainMenu::hideEvent(QHideEvent *e) {
	_emojiStatusPanel->hideFast();
}

void MainMenu::paintEvent(QPaintEvent *e) {
	auto p = Painter(this);
	const auto clip = e->rect();
	const auto cover = QRect(0, 0, width(), st::mainMenuCoverHeight);

	p.fillRect(clip, st::mainMenuBg);
	if (cover.intersects(clip)) {
		drawName(p);
	}
}

void MainMenu::drawName(Painter &p) {
	const auto widthText = width()
		- st::mainMenuCoverNameLeft
		- _toggleAccounts->rightSkip();

	const auto user = _controller->session().user();
	if (_nameVersion < user->nameVersion()) {
		_nameVersion = user->nameVersion();
		_name.setText(
			st::semiboldTextStyle,
			user->name(),
			Ui::NameTextOptions());
		moveBadge();
	}
	p.setFont(st::semiboldFont);
	p.setPen(st::windowBoldFg);
	const auto badgeWidth = _badge->widget()
		? _badge->widget()->width()
		: 0;
	const auto exteraBadgeWidth = _exteraBadge->widget()
		? _exteraBadge->widget()->width()
		: 0;
	const auto nameGap = badgeWidth ? st::semiboldFont->spacew : 0;
	const auto exteraGap = exteraBadgeWidth
		? st::infoVerifiedCheckPosition.x()
		: 0;
	const auto reserved = nameGap
		+ badgeWidth
		+ exteraGap
		+ exteraBadgeWidth;
	_name.drawLeftElided(
		p,
		st::mainMenuCoverNameLeft,
		st::mainMenuCoverNameTop,
		widthText - reserved,
		width());
}

void MainMenu::initResetScaleButton() {
	_controller->widget()->screenValue(
	) | rpl::map([](not_null<QScreen*> screen) {
		return rpl::single(
			screen->availableGeometry()
		) | rpl::then(
			base::qt_signal_producer(
				screen.get(),
				&QScreen::availableGeometryChanged
			)
		);
	}) | rpl::flatten_latest(
	) | rpl::map([](QRect available) {
		return (available.width() >= st::windowMinWidth)
			&& (available.height() >= st::windowMinHeight);
	}) | rpl::distinct_until_changed(
	) | rpl::on_next([=](bool good) {
		if (good) {
			_resetScaleButton.destroy();
		} else {
			_resetScaleButton.create(this);
			_resetScaleButton->addClickHandler([] {
				cSetConfigScale(style::kScaleDefault);
				Local::writeSettings();
				Core::Restart();
			});
			_resetScaleButton->show();
			updateControlsGeometry();
		}
	}, lifetime());
}

OthersUnreadState OtherAccountsUnreadStateCurrent(
		not_null<Main::Account*> current) {
	const auto &domain = Core::App().domain();
	auto counter = 0;
	auto allMuted = true;
	for (const auto &[index, account] : domain.accounts()) {
		if (account.get() == current) {
			continue;
		} else if (const auto session = account->maybeSession()) {
			counter += session->data().unreadWithMentionsBadge();
			if (!session->data().unreadWithMentionsBadgeMuted()) {
				allMuted = false;
			}
		}
	}
	return {
		.count = counter,
		.allMuted = allMuted,
	};
}

rpl::producer<OthersUnreadState> OtherAccountsUnreadState(
		not_null<Main::Account*> current) {
	return rpl::single(rpl::empty) | rpl::then(
		Core::App().unreadBadgeChanges()
	) | rpl::map([=] {
		return OtherAccountsUnreadStateCurrent(current);
	});
}

base::EventFilterResult MainMenu::redirectToInnerChecked(not_null<QEvent*> e) {
	if (_insideEventRedirect) {
		return base::EventFilterResult::Continue;
	}
	const auto weak = base::make_weak(this);
	_insideEventRedirect = true;
	QGuiApplication::sendEvent(_inner, e);
	if (weak) {
		_insideEventRedirect = false;
	}
	return base::EventFilterResult::Cancel;
}

void MainMenu::setupSwipe() {
	const auto outer = _controller->widget()->body();
	base::install_event_filter(this, outer, [=](not_null<QEvent*> e) {
		const auto type = e->type();
		if (type == QEvent::TouchBegin
			|| type == QEvent::TouchUpdate
			|| type == QEvent::TouchEnd
			|| type == QEvent::TouchCancel) {
			return redirectToInnerChecked(e);
		} else if (type == QEvent::Wheel) {
			const auto w = static_cast<QWheelEvent*>(e.get());
			const auto d = Ui::ScrollDeltaF(w);
			if (std::abs(d.x()) > std::abs(d.y())) {
				return redirectToInnerChecked(e);
			}
		}
		return base::EventFilterResult::Continue;
	});
	const auto handles = outer->testAttribute(Qt::WA_AcceptTouchEvents);
	if (!handles) {
		outer->setAttribute(Qt::WA_AcceptTouchEvents);
		lifetime().add([=] {
			outer->setAttribute(Qt::WA_AcceptTouchEvents, false);
		});
	}

	auto update = [=](Ui::Controls::SwipeContextData data) {
		if (data.translation < 0) {
			if (!_swipeBackData.callback) {
				_swipeBackData = Ui::Controls::SetupSwipeBack(
					this,
					[=]() -> std::pair<QColor, QColor> {
						return {
							st::historyForwardChooseBg->c,
							st::historyForwardChooseFg->c,
						};
					});
			}
			_swipeBackData.callback(data);
			return;
		} else if (_swipeBackData.lifetime) {
			_swipeBackData = {};
		}
	};

	auto init = [=](Ui::Controls::SwipeHandlerInitData data) {
		if (data.direction != Qt::LeftToRight) {
			return Ui::Controls::SwipeHandlerFinishData();
		}
		if (_emojiStatusPanel && _emojiStatusPanel->hasFocus()) {
			return Ui::Controls::SwipeHandlerFinishData();
		}
		return Ui::Controls::DefaultSwipeBackHandlerFinishData([=] {
			closeLayer();
		});
	};

	Ui::Controls::SetupSwipeHandler({
		.widget = _inner,
		.scroll = _scroll.data(),
		.update = std::move(update),
		.init = std::move(init),
	});
}

} // namespace Window
