#pragma once

#include "api/api_common.h"
#include "apiwrap.h"
#include "ayu/ayu_settings.h"
#include "ayu/features/gram_sync/gram_core.h"
#include "ayu/libs/json.hpp"
#include "data/data_histories.h"
#include "data/data_peer.h"
#include "data/data_search_controller.h"
#include "data/data_session.h"
#include "history/history_item.h"
#include "lang/lang_keys.h"
#include "main/main_session.h"
#include "styles/style_boxes.h"
#include "styles/style_layers.h"
#include "styles/style_settings.h"
#include "styles/style_window.h"
#include "ui/painter.h"
#include "ui/rp_widget.h"
#include "ui/toast/toast.h"
#include "ui/widgets/buttons.h"
#include "ui/widgets/fields/input_field.h"
#include "ui/widgets/labels.h"
#include "ui/widgets/scroll_area.h"
#include "ui/wrap/vertical_layout.h"
#include "window/section_memento.h"
#include "window/section_widget.h"
#include "window/window_session_controller.h"

#include <QtCore/QDateTime>
#include <QtCore/QMap>
#include <QtCore/QRegularExpression>
#include <QtCore/QSet>
#include <QtGui/QClipboard>
#include <QtGui/QGuiApplication>
#include <QtGui/QResizeEvent>

#include <algorithm>
#include <array>
#include <memory>
#include <vector>

namespace Ayu {

struct CollectedChatMsg {
	QString sender;
	QString text;
	qint64 timestamp = 0;
	bool isOut = false;
};

struct ChatLocalStats {
	int totalMessages = 0;
	int myMessages = 0;
	int otherMessages = 0;
	int myAvgLen = 0;
	int otherAvgLen = 0;
	int myInitiations = 0;
	int otherInitiations = 0;
	qint64 firstTs = 0;
	qint64 lastTs = 0;
	std::vector<std::pair<QString, int>> topSenders;
	std::vector<std::pair<QString, int>> topMyMessages;
	std::vector<std::pair<QString, int>> topWords;
	std::vector<std::pair<QString, int>> topEmojis;
	std::array<int, 24> hourCounts{};
	std::array<int, 7> weekdayCounts{}; // 0=Mon..6=Sun
};

inline QString StripUrlsForStats(QString text) {
	static const QRegularExpression urlRe(
		QStringLiteral("https?://\\S+|www\\.\\S+|t\\.me/\\S+|\\b[a-z0-9-]+\\.(com|ru|org|net|io|me|gg|one|ly|tv)\\b\\S*"),
		QRegularExpression::CaseInsensitiveOption);
	text.replace(urlRe, QString(" "));
	return text.simplified();
}

inline ChatLocalStats ComputeLocalStats(const std::vector<CollectedChatMsg> &msgs) {
	ChatLocalStats stats;
	stats.totalMessages = static_cast<int>(msgs.size());
	if (msgs.empty()) {
		return stats;
	}

	static const QSet<QString> stopWords = {
		u"что"_q, u"как"_q, u"это"_q, u"для"_q, u"или"_q, u"при"_q,
		u"так"_q, u"все"_q, u"всё"_q, u"она"_q, u"они"_q, u"его"_q,
		u"уже"_q, u"вот"_q, u"про"_q, u"нет"_q, u"ещё"_q, u"еще"_q,
		u"там"_q, u"тут"_q, u"кто"_q, u"где"_q, u"если"_q, u"мне"_q,
		u"тебе"_q, u"меня"_q, u"тебя"_q, u"было"_q, u"быть"_q,
		u"будет"_q, u"просто"_q, u"только"_q, u"можно"_q, u"надо"_q,
		u"даже"_q, u"тоже"_q, u"потом"_q, u"когда"_q, u"чтобы"_q,
		u"очень"_q, u"того"_q, u"этого"_q, u"пока"_q, u"нужно"_q,
		u"сейчас"_q, u"вообще"_q, u"типа"_q, u"короче"_q,
		u"https"_q, u"http"_q, u"www"_q, u"com"_q, u"drive"_q,
		u"google"_q, u"mail"_q, u"link"_q, u"usp"_q, u"folders"_q,
		u"docs"_q, u"sharing"_q, u"public"_q, u"the"_q, u"and"_q,
		u"for"_q, u"you"_q, u"that"_q, u"with"_q, u"this"_q, u"not"_q
	};

	QMap<QString, int> senderMap;
	QMap<QString, int> myPhraseMap;
	QMap<QString, int> wordMap;
	QMap<QString, int> emojiMap;
	static const QRegularExpression wordRe(QStringLiteral("[\\p{L}]{3,}"));

	stats.firstTs = msgs.front().timestamp;
	stats.lastTs = msgs.front().timestamp;
	qint64 myChars = 0;
	qint64 otherChars = 0;
	qint64 prevTs = 0;

	for (const auto &m : msgs) {
		if (m.timestamp > 0) {
			stats.firstTs = std::min(stats.firstTs, m.timestamp);
			stats.lastTs = std::max(stats.lastTs, m.timestamp);
			const auto dt = QDateTime::fromSecsSinceEpoch(m.timestamp);
			const int h = dt.time().hour();
			if (h >= 0 && h < 24) {
				stats.hourCounts[h]++;
			}
			const int dow = dt.date().dayOfWeek() - 1; // 0=Mon..6=Sun
			if (dow >= 0 && dow < 7) {
				stats.weekdayCounts[dow]++;
			}
			if (prevTs == 0 || (m.timestamp - prevTs) >= 3 * 3600) {
				if (m.isOut) stats.myInitiations++;
				else stats.otherInitiations++;
			}
			prevTs = m.timestamp;
		}

		const auto cleanText = StripUrlsForStats(m.text);
		if (m.isOut) {
			stats.myMessages++;
			myChars += cleanText.size();
			if (!cleanText.isEmpty() && cleanText.size() <= 48) {
				myPhraseMap[cleanText.toLower()]++;
			}
		} else {
			stats.otherMessages++;
			otherChars += cleanText.size();
		}

		const auto senderName = m.sender.isEmpty() ? QString("Неизвестный") : m.sender;
		senderMap[senderName]++;

		const auto lower = cleanText.toLower();
		auto it = wordRe.globalMatch(lower);
		while (it.hasNext()) {
			const auto w = it.next().captured(0);
			if (!stopWords.contains(w)) {
				wordMap[w]++;
			}
		}

		const auto ucs4 = m.text.toUcs4();
		for (uint32 cp : ucs4) {
			if ((cp >= 0x1F300 && cp <= 0x1FAFF) || (cp >= 0x2600 && cp <= 0x27BF)) {
				const auto em = QString::fromUcs4(&cp, 1);
				emojiMap[em]++;
			}
		}
	}

	stats.myAvgLen = stats.myMessages > 0 ? int(myChars / stats.myMessages) : 0;
	stats.otherAvgLen = stats.otherMessages > 0 ? int(otherChars / stats.otherMessages) : 0;

	auto topK = [](const QMap<QString, int> &mp, int k, int minCount = 1) {
		std::vector<std::pair<QString, int>> vec;
		vec.reserve(mp.size());
		for (auto i = mp.begin(); i != mp.end(); ++i) {
			if (i.value() >= minCount) {
				vec.emplace_back(i.key(), i.value());
			}
		}
		std::sort(vec.begin(), vec.end(), [](const auto &a, const auto &b) {
			return a.second > b.second;
		});
		if (static_cast<int>(vec.size()) > k) {
			vec.resize(k);
		}
		return vec;
	};

	stats.topSenders = topK(senderMap, 5);
	stats.topMyMessages = topK(myPhraseMap, 5, 2);
	if (stats.topMyMessages.empty()) {
		stats.topMyMessages = topK(myPhraseMap, 5, 1);
	}
	stats.topWords = topK(wordMap, 8);
	stats.topEmojis = topK(emojiMap, 5);
	return stats;
}

class DonutBalanceWidget final : public Ui::RpWidget {
public:
	explicit DonutBalanceWidget(QWidget *parent)
	: Ui::RpWidget(parent) {
		setMinimumHeight(210);
		setMaximumHeight(210);
	}

	void setStats(const ChatLocalStats &s, const QString &peerName) {
		_stats = s;
		_peerName = peerName;
		update();
	}

protected:
	void paintEvent(QPaintEvent *) override {
		QPainter p(this);
		p.setRenderHint(QPainter::Antialiasing, true);

		const int w = width();
		const int h = height();
		p.setPen(Qt::NoPen);
		p.setBrush(QColor(255, 255, 255, 10));
		p.drawRoundedRect(0, 0, w, h, 16, 16);

		QFont titleFont = p.font();
		titleFont.setPixelSize(14);
		titleFont.setBold(true);
		p.setFont(titleFont);
		p.setPen(QColor(235, 240, 250));
		p.drawText(18, 28, QString("Баланс общения: Ты vs %1").arg(_peerName));

		const int total = std::max(1, _stats.totalMessages);
		const double myRatio = double(_stats.myMessages) / double(total);
		const int myPct = int(myRatio * 100.0 + 0.5);
		const int otherPct = 100 - myPct;

		// Donut on the left
		const int ringSize = 122;
		const QRectF ringRect(24, 52, ringSize, ringSize);
		const int thickness = 18;
		const QRectF arcRect = ringRect.adjusted(thickness / 2.0, thickness / 2.0, -thickness / 2.0, -thickness / 2.0);

		QPen bgPen(QColor(168, 85, 247, 220), thickness, Qt::SolidLine, Qt::FlatCap);
		p.setPen(bgPen);
		p.setBrush(Qt::NoBrush);
		p.drawArc(arcRect, 0, 360 * 16);

		QPen myPen(QColor(10, 149, 255, 245), thickness, Qt::SolidLine, Qt::RoundCap);
		p.setPen(myPen);
		p.drawArc(arcRect, 90 * 16, -int(myRatio * 360.0 * 16.0));

		// Center text in donut
		QFont bigFont = p.font();
		bigFont.setPixelSize(22);
		bigFont.setBold(true);
		p.setFont(bigFont);
		p.setPen(QColor(255, 255, 255));
		p.drawText(ringRect, Qt::AlignCenter, QString::number(_stats.totalMessages));

		QFont subFont = p.font();
		subFont.setPixelSize(11);
		subFont.setBold(false);
		p.setFont(subFont);
		p.setPen(QColor(160, 175, 195));
		p.drawText(QRectF(24, 176, ringSize, 20), Qt::AlignCenter, QString("всего сообщений"));

		// Right metrics
		const int rx = 172;
		auto drawLegend = [&](int y, const QColor &c, const QString &label, const QString &val) {
			p.setPen(Qt::NoPen);
			p.setBrush(c);
			p.drawEllipse(rx, y + 3, 10, 10);
			p.setPen(QColor(225, 232, 245));
			QFont lf = p.font();
			lf.setPixelSize(13);
			lf.setBold(true);
			p.setFont(lf);
			p.drawText(rx + 18, y + 12, label);
			lf.setBold(false);
			lf.setPixelSize(12);
			p.setFont(lf);
			p.setPen(QColor(160, 175, 195));
			p.drawText(rx + 18, y + 29, val);
		};

		drawLegend(
			54,
			QColor(10, 149, 255),
			QString("Ты: %1 (%2%)").arg(_stats.myMessages).arg(myPct),
			QString("Ср. длина: %1 симв. · Начал диалог: %2×").arg(_stats.myAvgLen).arg(_stats.myInitiations));

		drawLegend(
			106,
			QColor(168, 85, 247),
			QString("%1: %2 (%3%)").arg(_peerName).arg(_stats.otherMessages).arg(otherPct),
			QString("Ср. длина: %1 симв. · Начал(а) диалог: %2×").arg(_stats.otherAvgLen).arg(_stats.otherInitiations));

		const auto d1 = QDateTime::fromSecsSinceEpoch(_stats.firstTs).toString("dd.MM.yyyy");
		const auto d2 = QDateTime::fromSecsSinceEpoch(_stats.lastTs).toString("dd.MM.yyyy");
		p.setPen(QColor(140, 155, 175));
		p.drawText(rx, 176, QString("Период: %1 — %2").arg(d1, d2));
	}

private:
	ChatLocalStats _stats;
	QString _peerName;
};

class TopPhrasesWidget final : public Ui::RpWidget {
public:
	explicit TopPhrasesWidget(QWidget *parent)
	: Ui::RpWidget(parent) {
		setMinimumHeight(210);
		setMaximumHeight(210);
	}

	void setStats(const ChatLocalStats &s) {
		_stats = s;
		update();
	}

protected:
	void paintEvent(QPaintEvent *) override {
		QPainter p(this);
		p.setRenderHint(QPainter::Antialiasing, true);

		const int w = width();
		const int h = height();
		p.setPen(Qt::NoPen);
		p.setBrush(QColor(255, 255, 255, 10));
		p.drawRoundedRect(0, 0, w, h, 16, 16);

		QFont titleFont = p.font();
		titleFont.setPixelSize(14);
		titleFont.setBold(true);
		p.setFont(titleFont);
		p.setPen(QColor(235, 240, 250));
		p.drawText(18, 28, QString("Твои самые частые сообщения и слова"));

		const auto &items = !_stats.topMyMessages.empty() ? _stats.topMyMessages : _stats.topWords;
		int maxCnt = 1;
		for (const auto &[_, cnt] : items) {
			maxCnt = std::max(maxCnt, cnt);
		}

		QFont rowFont = p.font();
		rowFont.setPixelSize(12);
		rowFont.setBold(false);
		p.setFont(rowFont);

		int y = 46;
		const int maxRows = std::min(5, int(items.size()));
		for (int i = 0; i < maxRows; ++i) {
			const auto &[phrase, cnt] = items[i];
			const float ratio = float(cnt) / float(maxCnt);
			const int barAreaW = std::max(80, w - 36);
			const int fillW = std::max(14, int(barAreaW * ratio));

			p.setPen(Qt::NoPen);
			p.setBrush(QColor(255, 255, 255, 12));
			p.drawRoundedRect(18, y + 14, barAreaW, 7, 3, 3);

			p.setBrush(QColor(56, 189, 248, 220));
			p.drawRoundedRect(18, y + 14, fillW, 7, 3, 3);

			p.setPen(QColor(230, 236, 245));
			const auto clipped = p.fontMetrics().elidedText(phrase, Qt::ElideRight, barAreaW - 50);
			p.drawText(18, y + 10, clipped);
			p.setPen(QColor(125, 211, 252));
			p.drawText(QRect(18, y - 2, barAreaW, 14), Qt::AlignRight, QString("%1×").arg(cnt));
			y += 27;
		}

		if (items.empty()) {
			p.setPen(QColor(150, 165, 185));
			p.drawText(18, 80, QString("Недостаточно повторяющихся текстовых фраз"));
		}

		if (!_stats.topEmojis.empty()) {
			QStringList ems;
			for (const auto &[e, cnt] : _stats.topEmojis) {
				ems << QString("%1 %2").arg(e).arg(cnt);
			}
			p.setPen(QColor(185, 200, 220));
			p.drawText(18, h - 14, QString("Топ эмодзи: %1").arg(ems.join("   ")));
		}
	}

private:
	ChatLocalStats _stats;
};

class ActivityBarsWidget final : public Ui::RpWidget {
public:
	ActivityBarsWidget(QWidget *parent, bool weeklyMode)
	: Ui::RpWidget(parent)
	, _weekly(weeklyMode) {
		setMinimumHeight(145);
		setMaximumHeight(145);
	}

	void setCounts(const std::array<int, 24> &hours, const std::array<int, 7> &weekdays) {
		_hours = hours;
		_weekdays = weekdays;
		update();
	}

protected:
	void paintEvent(QPaintEvent *) override {
		QPainter p(this);
		p.setRenderHint(QPainter::Antialiasing, true);

		const int w = width();
		const int h = height();
		p.setPen(Qt::NoPen);
		p.setBrush(QColor(255, 255, 255, 10));
		p.drawRoundedRect(0, 0, w, h, 16, 16);

		QFont tf = p.font();
		tf.setPixelSize(13);
		tf.setBold(true);
		p.setFont(tf);
		p.setPen(QColor(235, 240, 250));

		const int padX = 18;
		const int padTop = 40;
		const int padBottom = 26;
		const int chartH = std::max(20, h - padTop - padBottom);

		if (!_weekly) {
			int peakH = 0;
			int maxVal = 1;
			for (int i = 0; i < 24; ++i) {
				if (_hours[i] > maxVal) {
					maxVal = _hours[i];
					peakH = i;
				}
			}
			p.drawText(18, 25, QString("Активность по часам (пик в %1:00)").arg(peakH, 2, 10, QChar('0')));

			const float step = float(w - padX * 2) / 24.0f;
			const float barW = std::max(4.0f, step - 3.0f);
			for (int i = 0; i < 24; ++i) {
				const float ratio = float(_hours[i]) / float(maxVal);
				const float bh = std::max(4.0f, ratio * float(chartH));
				const float x = padX + i * step + (step - barW) * 0.5f;
				const float y = padTop + (chartH - bh);
				p.setBrush(i == peakH ? QColor(10, 149, 255, 245) : QColor(10, 149, 255, 115));
				p.drawRoundedRect(QRectF(x, y, barW, bh), 3.0, 3.0);
			}

			QFont lf = p.font();
			lf.setPixelSize(10);
			lf.setBold(false);
			p.setFont(lf);
			p.setPen(QColor(160, 175, 195));
			for (int mark : { 0, 6, 12, 18, 23 }) {
				p.drawText(int(padX + mark * step), h - 8, QString("%1:00").arg(mark, 2, 10, QChar('0')));
			}
		} else {
			static const char *kDays[7] = { "Пн", "Вт", "Ср", "Чт", "Пт", "Сб", "Вс" };
			int peakD = 0;
			int maxVal = 1;
			for (int i = 0; i < 7; ++i) {
				if (_weekdays[i] > maxVal) {
					maxVal = _weekdays[i];
					peakD = i;
				}
			}
			p.drawText(18, 25, QString("Активность по дням недели (пик: %1)").arg(QString::fromUtf8(kDays[peakD])));

			const float step = float(w - padX * 2) / 7.0f;
			const float barW = std::min(34.0f, std::max(12.0f, step - 12.0f));
			QFont lf = p.font();
			lf.setPixelSize(11);
			lf.setBold(false);
			p.setFont(lf);
			for (int i = 0; i < 7; ++i) {
				const float ratio = float(_weekdays[i]) / float(maxVal);
				const float bh = std::max(4.0f, ratio * float(chartH));
				const float x = padX + i * step + (step - barW) * 0.5f;
				const float y = padTop + (chartH - bh);
				p.setPen(Qt::NoPen);
				p.setBrush(i == peakD ? QColor(168, 85, 247, 240) : QColor(168, 85, 247, 115));
				p.drawRoundedRect(QRectF(x, y, barW, bh), 5.0, 5.0);
				p.setPen(QColor(175, 190, 210));
				p.drawText(QRectF(padX + i * step, h - 22, step, 18), Qt::AlignCenter, QString::fromUtf8(kDays[i]));
			}
		}
	}

private:
	bool _weekly = false;
	std::array<int, 24> _hours{};
	std::array<int, 7> _weekdays{};
};

class AiTextCard final : public Ui::RpWidget {
public:
	AiTextCard(QWidget *parent, const QString &title, const QColor &accent)
	: Ui::RpWidget(parent)
	, _accent(accent)
	, _title(this, rpl::single(title), st::boxTitle)
	, _body(this, rpl::single(QString()), st::defaultFlatLabel) {
		_body->setSelectable(true);
	}

	void setBodyText(const QString &text) {
		_body->setText(text);
		updateLayout(width());
	}

protected:
	void resizeEvent(QResizeEvent *e) override {
		updateLayout(e->size().width());
	}

	void paintEvent(QPaintEvent *) override {
		QPainter p(this);
		p.setRenderHint(QPainter::Antialiasing, true);
		p.setPen(QPen(QColor(_accent.red(), _accent.green(), _accent.blue(), 85), 1.0));
		p.setBrush(QColor(_accent.red(), _accent.green(), _accent.blue(), 22));
		p.drawRoundedRect(QRectF(0.5, 0.5, width() - 1.0, height() - 1.0), 16, 16);
	}

private:
	void updateLayout(int w) {
		const int pad = 16;
		const int innerW = std::max(120, w - pad * 2);
		_title->resizeToWidth(innerW);
		_title->moveToLeft(pad, pad);
		_body->resizeToWidth(innerW);
		_body->moveToLeft(pad, pad + _title->height() + 8);
		const int totalH = pad + _title->height() + 8 + _body->height() + pad;
		setMinimumHeight(totalH);
		setMaximumHeight(totalH);
	}

	QColor _accent;
	object_ptr<Ui::FlatLabel> _title;
	object_ptr<Ui::FlatLabel> _body;
};

struct ParsedAiInsights {
	QString personality;
	QString partner;
	QString dynamics;
};

inline ParsedAiInsights ParseAiSections(const QString &raw) {
	ParsedAiInsights res;
	const int pIdx = raw.indexOf(QString("[ЛИЧНОСТЬ]"));
	const int sIdx = raw.indexOf(QString("[СОБЕСЕДНИК]"));
	const int dIdx = raw.indexOf(QString("[ДИНАМИКА]"));
	if (pIdx != -1 && sIdx != -1 && dIdx != -1 && pIdx < sIdx && sIdx < dIdx) {
		res.personality = raw.mid(pIdx + 10, sIdx - (pIdx + 10)).trimmed();
		res.partner = raw.mid(sIdx + 12, dIdx - (sIdx + 12)).trimmed();
		res.dynamics = raw.mid(dIdx + 10).trimmed();
	} else {
		res.personality = raw.trimmed();
	}
	return res;
}

class ChatAiSectionWidget;

class ChatAiSectionMemento final : public Window::SectionMemento {
public:
	explicit ChatAiSectionMemento(not_null<PeerData*> peer)
	: _peer(peer) {
	}

	object_ptr<Window::SectionWidget> createWidget(
		QWidget *parent,
		not_null<Window::SessionController*> controller,
		Window::Column column,
		const QRect &geometry) override;

private:
	not_null<PeerData*> _peer;
};

class ChatAiSectionWidget final : public Window::SectionWidget {
public:
	ChatAiSectionWidget(
		QWidget *parent,
		not_null<Window::SessionController*> controller,
		not_null<PeerData*> peer)
	: Window::SectionWidget(parent, controller)
	, _peer(peer)
	, _scroll(this) {
		_content = _scroll->setOwnedWidget(object_ptr<Ui::VerticalLayout>(_scroll));
		buildUi();
	}

	Dialogs::RowDescriptor activeChat() const override {
		return Dialogs::RowDescriptor(_peer->owner().history(_peer), FullMsgId());
	}

	bool hasTopBarShadow() const override {
		return true;
	}

	QPixmap grabForShowAnimation(const Window::SectionSlideParams &) override {
		return Ui::GrabWidget(this);
	}

	bool showInternal(
		not_null<Window::SectionMemento*> memento,
		const Window::SectionShow &) override {
		return false;
	}

	std::shared_ptr<Window::SectionMemento> createMemento() override {
		return std::make_shared<ChatAiSectionMemento>(_peer);
	}

	bool floatPlayerHandleWheelEvent(QEvent *e) override {
		return false;
	}

	QRect floatPlayerAvailableRect() override {
		return rect();
	}

protected:
	void resizeEvent(QResizeEvent *e) override {
		const int w = width();
		const int h = height();
		_scroll->setGeometry(0, 0, w, h);
		_content->resizeToWidth(std::max(320, w - 24));
		if (_chartsRow) {
			const int cw = std::max(300, _content->width() - 32);
			const int half = std::max(140, (cw - 12) / 2);
			_donut->setGeometry(0, 0, half, 210);
			_phrases->setGeometry(half + 12, 0, cw - half - 12, 210);
			_chartsRow->setMinimumHeight(210);
			_chartsRow->setMaximumHeight(210);
		}
		if (_barsRow) {
			const int cw = std::max(300, _content->width() - 32);
			const int half = std::max(140, (cw - 12) / 2);
			_hourBars->setGeometry(0, 0, half, 145);
			_weekBars->setGeometry(half + 12, 0, cw - half - 12, 145);
			_barsRow->setMinimumHeight(145);
			_barsRow->setMaximumHeight(145);
		}
		if (_aiCardsRow) {
			const int cw = std::max(300, _content->width() - 32);
			if (cw >= 760) {
				const int third = std::max(200, (cw - 24) / 3);
				_cardPersonality->setGeometry(0, 0, third, _cardPersonality->height());
				_cardPartner->setGeometry(third + 12, 0, third, _cardPartner->height());
				_cardDynamics->setGeometry((third + 12) * 2, 0, cw - (third + 12) * 2, _cardDynamics->height());
				const int maxH = std::max({
					_cardPersonality->isHidden() ? 0 : _cardPersonality->height(),
					_cardPartner->isHidden() ? 0 : _cardPartner->height(),
					_cardDynamics->isHidden() ? 0 : _cardDynamics->height(),
					140
				});
				_aiCardsRow->setMinimumHeight(maxH);
				_aiCardsRow->setMaximumHeight(maxH);
			} else {
				int y = 0;
				for (AiTextCard *card : { _cardPersonality.data(), _cardPartner.data(), _cardDynamics.data() }) {
					if (card && !card->isHidden()) {
						card->setGeometry(0, y, cw, card->height());
						y += card->height() + 10;
					}
				}
				const int totalH = std::max(120, y);
				_aiCardsRow->setMinimumHeight(totalH);
				_aiCardsRow->setMaximumHeight(totalH);
			}
		}
	}

	void paintEvent(QPaintEvent *) override {
		QPainter p(this);
		p.fillRect(rect(), st::windowBg);
	}

	void showAnimatedHook(const Window::SectionSlideParams &) override {}
	void showFinishedHook() override {}
	void doSetInnerFocus() override {}

private:
	void buildUi() {
		struct State {
			int limit = 500;
			bool running = false;
			std::vector<CollectedChatMsg> messages;
			QString lastReportText;
			nlohmann::json conversation = nlohmann::json::array();
			QString systemPrompt;
		};
		auto state = std::make_shared<State>();

		const auto topWrap = _content->add(
			object_ptr<Ui::VerticalLayout>(_content),
			style::margins(16, 14, 16, 8));

		const auto backBtn = topWrap->add(object_ptr<Ui::SettingsButton>(
			topWrap,
			rpl::single(QString("← Назад в чат")),
			st::settingsButtonNoIcon));
		backBtn->addClickHandler([=] {
			controller()->showBackFromStack();
		});

		topWrap->add(
			object_ptr<Ui::FlatLabel>(
				topWrap,
				rpl::single(QString("ИИ-аналитика чата: %1").arg(_peer->name())),
				st::boxTitle),
			style::margins(16, 8, 16, 2));

		_statusLabel = topWrap->add(
			object_ptr<Ui::FlatLabel>(
				topWrap,
				rpl::single(QString("Выберите глубину анализа (100 / 500 / 1000) и нажмите «Запустить анализ».")),
				st::boxDividerLabel),
			style::margins(16, 0, 16, 8));

		// Depth buttons
		auto setDepthBtn = [&](int count, const QString &label) {
			const auto b = topWrap->add(object_ptr<Ui::SettingsButton>(
				topWrap,
				rpl::single(label),
				st::settingsButtonNoIcon));
			b->addClickHandler([=] {
				if (state->running) return;
				state->limit = count;
				_statusLabel->setText(QString("Выбрана глубина: %1 сообщений. Нажмите «Запустить анализ».").arg(count));
			});
		};
		setDepthBtn(100, QString("• Глубина: 100 сообщений (быстро)"));
		setDepthBtn(500, QString("• Глубина: 500 сообщений (рекомендуется)"));
		setDepthBtn(1000, QString("• Глубина: 1000 сообщений (подробно)"));

		// API key inline input if not set
		_keyInput = topWrap->add(
			object_ptr<Ui::InputField>(
				topWrap,
				st::defaultInputField,
				rpl::single(QString("API-ключ (Gemini / OpenAI / OpenRouter / Groq / DeepSeek)")),
				AyuSettings::getInstance().aiApiKey()),
			style::margins(16, 6, 16, 6));
		if (!AyuSettings::getInstance().aiApiKey().trimmed().isEmpty()) {
			_keyInput->hide();
		}

		const auto runBtn = topWrap->add(object_ptr<Ui::SettingsButton>(
			topWrap,
			rpl::single(QString("▶ Запустить анализ чата (") + (AyuSettings::getInstance().cloudSyncUrl().trimmed().isEmpty() ? QString("Прямой запрос") : QString("Proxy: US Render")) + QString(")")),
			st::settingsButtonNoIcon));

		// Charts row 1: Donut + Top phrases
		_chartsRow = _content->add(
			object_ptr<Ui::RpWidget>(_content),
			style::margins(16, 8, 16, 8));
		_donut = Ui::CreateChild<DonutBalanceWidget>(_chartsRow);
		_phrases = Ui::CreateChild<TopPhrasesWidget>(_chartsRow);
		_chartsRow->hide();

		// Charts row 2: Hours + Weekdays
		_barsRow = _content->add(
			object_ptr<Ui::RpWidget>(_content),
			style::margins(16, 4, 16, 12));
		_hourBars = Ui::CreateChild<ActivityBarsWidget>(_barsRow, false);
		_weekBars = Ui::CreateChild<ActivityBarsWidget>(_barsRow, true);
		_barsRow->hide();

		// 3 AI cards in 3-column adaptive row
		_aiCardsRow = _content->add(
			object_ptr<Ui::RpWidget>(_content),
			style::margins(16, 6, 16, 12));
		_cardPersonality = Ui::CreateChild<AiTextCard>(_aiCardsRow, QString("🧠 Твой тип личности"), QColor(10, 149, 255));
		_cardPartner = Ui::CreateChild<AiTextCard>(_aiCardsRow, QString("👤 Профиль собеседника"), QColor(16, 185, 129));
		_cardDynamics = Ui::CreateChild<AiTextCard>(_aiCardsRow, QString("⚡ Динамика и темы"), QColor(245, 158, 11));
		_aiCardsRow->hide();
		_cardPersonality->hide();
		_cardPartner->hide();
		_cardDynamics->hide();

		// Actions & Mini-chat
		const auto bottomWrap = _content->add(
			object_ptr<Ui::VerticalLayout>(_content),
			style::margins(16, 4, 16, 24));

		const auto copyBtn = bottomWrap->add(object_ptr<Ui::SettingsButton>(
			bottomWrap,
			rpl::single(QString("📋 Скопировать полный отчёт")),
			st::settingsButtonNoIcon));
		copyBtn->hide();
		copyBtn->addClickHandler([=] {
			if (!state->lastReportText.isEmpty()) {
				QGuiApplication::clipboard()->setText(state->lastReportText);
				Ui::Toast::Show(QString("Отчёт скопирован"));
			}
		});

		const auto askTitle = bottomWrap->add(
			object_ptr<Ui::FlatLabel>(
				bottomWrap,
				rpl::single(QString("💬 Задать вопрос по этой переписке")),
				st::boxTitle),
			style::margins(16, 12, 16, 6));
		askTitle->hide();

		const auto askHistory = bottomWrap->add(
			object_ptr<Ui::FlatLabel>(
				bottomWrap,
				rpl::single(QString()),
				st::defaultFlatLabel),
			style::margins(16, 2, 16, 6));
		askHistory->setSelectable(true);
		askHistory->hide();

		const auto askField = bottomWrap->add(
			object_ptr<Ui::InputField>(
				bottomWrap,
				st::defaultInputField,
				rpl::single(QString("Например: Какие у нас общие планы?")),
				QString()),
			style::margins(16, 4, 16, 6));
		askField->hide();

		const auto askBtn = bottomWrap->add(object_ptr<Ui::SettingsButton>(
			bottomWrap,
			rpl::single(QString("Отправить вопрос ИИ")),
			st::settingsButtonNoIcon));
		askBtn->hide();

		auto runAiCall = [=](
				const nlohmann::json &conv,
				const QString &sysPrompt,
				Fn<void(bool ok, QString text)> done) {
			const auto &s = AyuSettings::getInstance();
			nlohmann::json req;
			req["provider"] = s.aiProvider().toStdString();
			req["api_key"] = s.aiApiKey().trimmed().toStdString();
			req["model"] = s.aiModel().trimmed().toStdString();
			req["base_url"] = s.aiBaseUrl().trimmed().toStdString();
			req["proxy_url"] = s.cloudSyncUrl().trimmed().toStdString();
			req["proxy_token"] = s.cloudSyncToken().trimmed().toStdString();
			req["system_prompt"] = sysPrompt.toStdString();
			req["messages"] = conv;
			const auto payload = req.dump();

			crl::async([payload, guard = crl::guard(this, [=](bool ok, QString text) {
				done(ok, std::move(text));
			})]() mutable {
				char *raw = gram_core_ai_chat_json(payload.c_str());
				QString outText;
				bool ok = false;
				if (raw) {
					auto parsed = nlohmann::json::parse(raw, nullptr, false);
					gram_core_free_string(raw);
					if (!parsed.is_discarded()) {
						ok = parsed.value("ok", false);
						outText = ok
							? QString::fromStdString(parsed.value("reply", std::string()))
							: QString::fromStdString(parsed.value("error", std::string("Ошибка ИИ")));
					} else {
						outText = QString("Невалидный JSON от gram_core");
					}
				} else {
					outText = QString("Пустой ответ от gram_core");
				}
				crl::on_main([guard, ok, outText]() mutable {
					guard(ok, std::move(outText));
				});
			});
		};

		auto qaText = std::make_shared<QString>();
		askBtn->addClickHandler([=] {
			const auto q = askField->getLastText().trimmed();
			if (q.isEmpty() || state->running) return;
			state->running = true;
			askBtn->setDisabled(true);
			_statusLabel->setText(QString("ИИ отвечает на ваш вопрос..."));
			state->conversation.push_back({ { "role", "user" }, { "content", q.toStdString() } });
			askField->setText(QString());

			runAiCall(state->conversation, state->systemPrompt, [=](bool ok, QString reply) {
				state->running = false;
				askBtn->setDisabled(false);
				if (!ok) {
					_statusLabel->setText(QString("Ошибка ИИ: %1").arg(reply));
					return;
				}
				state->conversation.push_back({ { "role", "assistant" }, { "content", reply.toStdString() } });
				_statusLabel->setText(QString("Готово"));
				*qaText += QString("Вы: %1\nИИ: %2\n\n").arg(q, reply);
				askHistory->setText(*qaText);
				askHistory->show();
				state->lastReportText += QString("\n\nВопрос: %1\nОтвет: %2").arg(q, reply);
			});
		});

		runBtn->addClickHandler([=] {
			if (state->running) return;
			const auto enteredKey = _keyInput->getLastText().trimmed();
			if (!enteredKey.isEmpty()) {
				AyuSettings::getInstance().setAiApiKey(enteredKey);
			}
			if (AyuSettings::getInstance().aiApiKey().trimmed().isEmpty()) {
				Ui::Toast::Show(QString("Введите API-ключ"));
				return;
			}

			state->running = true;
			state->messages.clear();
			state->conversation = nlohmann::json::array();
			_statusLabel->setText(QString("Загрузка сообщений (0 / %1)...").arg(state->limit));

			auto fetchNext = std::make_shared<Fn<void(MsgId)>>();
			*fetchNext = [=](MsgId offsetId) {
				const int remaining = state->limit - static_cast<int>(state->messages.size());
				if (remaining <= 0) {
					std::reverse(state->messages.begin(), state->messages.end());
					const auto stats = ComputeLocalStats(state->messages);

					_donut->setStats(stats, _peer->name());
					_phrases->setStats(stats);
					_chartsRow->show();

					_hourBars->setCounts(stats.hourCounts, stats.weekdayCounts);
					_weekBars->setCounts(stats.hourCounts, stats.weekdayCounts);
					_barsRow->show();
					resizeEvent(nullptr);

					QString digest;
					const int maxChars = 12000;
					for (int i = int(state->messages.size()) - 1; i >= 0; --i) {
						const auto &m = state->messages[i];
						const auto dt = QDateTime::fromSecsSinceEpoch(m.timestamp).toString("dd.MM HH:mm");
						const auto line = QString("[%1] %2: %3\n").arg(dt, m.sender, m.text);
						if (digest.size() + line.size() > maxChars) break;
						digest.prepend(line);
					}

					state->systemPrompt = QString(
						"Ты психолог-аналитик переписок. По фрагменту чата с «%1» ответь строго в 3 коротких раздела с точными тегами:\n"
						"[ЛИЧНОСТЬ]\nОпиши тип личности и стиль общения автора (обозначен как «Вы» или отправитель исходящих), его манеру речи и эмоции (3-4 предложения).\n"
						"[СОБЕСЕДНИК]\nОпиши стиль общения собеседника (%1), его характер и отношение в диалоге (3-4 предложения).\n"
						"[ДИНАМИКА]\nГлавные темы, кто задаёт тон и общая динамика общения (2-3 предложения)."
					).arg(_peer->name());

					const auto userPrompt = QString("Сообщений: %1 (Ты: %2, %3: %4).\nПереписка:\n%5")
						.arg(stats.totalMessages)
						.arg(stats.myMessages)
						.arg(_peer->name())
						.arg(stats.otherMessages)
						.arg(digest);
					state->conversation.push_back({ { "role", "user" }, { "content", userPrompt.toStdString() } });

					_statusLabel->setText(QString("Графики построены (%1 сообщ.). ИИ формирует психологический портрет...").arg(stats.totalMessages));
					_aiCardsRow->show();
					_cardPersonality->setBodyText(QString("ИИ анализирует стиль общения..."));
					_cardPersonality->show();
					_cardPartner->hide();
					_cardDynamics->hide();
					resizeEvent(nullptr);

					runAiCall(state->conversation, state->systemPrompt, [=](bool ok, QString reply) {
						state->running = false;
						if (!ok) {
							_statusLabel->setText(QString("Ошибка ИИ: %1").arg(reply));
							_cardPersonality->setBodyText(reply);
							resizeEvent(nullptr);
							return;
						}
						state->conversation.push_back({ { "role", "assistant" }, { "content", reply.toStdString() } });
						_statusLabel->setText(QString("Готово · Проанализировано %1 сообщений").arg(stats.totalMessages));

						const auto parsed = ParseAiSections(reply);
						_cardPersonality->setBodyText(parsed.personality);
						_cardPersonality->show();
						if (!parsed.partner.isEmpty()) {
							_cardPartner->setBodyText(parsed.partner);
							_cardPartner->show();
						}
						if (!parsed.dynamics.isEmpty()) {
							_cardDynamics->setBodyText(parsed.dynamics);
							_cardDynamics->show();
						}
						resizeEvent(nullptr);

						state->lastReportText = QString("Аналитика чата «%1» (%2 сообщ.)\n\n%3")
							.arg(_peer->name())
							.arg(stats.totalMessages)
							.arg(reply);
						copyBtn->show();
						askTitle->show();
						askField->show();
						askBtn->show();
					});
					return;
				}

				const int batch = std::min(100, remaining);
				auto request = MTPmessages_GetHistory(
					_peer->input(),
					MTP_int(offsetId.bare),
					MTP_int(0),
					MTP_int(0),
					MTP_int(batch),
					MTP_int(0),
					MTP_int(0),
					MTP_long(0));

				_peer->session().api().request(std::move(request)).done([=](const Api::HistoryRequestResult &result) {
					auto parsed = Api::ParseHistoryResult(_peer, offsetId, Data::LoadDirection::Before, result);
					MsgId minId;
					for (const auto &id : parsed.messageIds) {
						if (!minId || id < minId) minId = id;
						if (const auto item = _peer->owner().message(_peer->id, id)) {
							const auto txt = item->originalText().text.trimmed();
							if (!txt.isEmpty()) {
								CollectedChatMsg cm;
								cm.isOut = item->out();
								cm.sender = cm.isOut
									? QString("Вы")
									: (item->from() ? item->from()->name() : _peer->name());
								cm.text = txt;
								cm.timestamp = item->date();
								state->messages.push_back(std::move(cm));
							}
						}
					}
					_statusLabel->setText(QString("Загрузка сообщений (%1 / %2)...").arg(state->messages.size()).arg(state->limit));
					if (!parsed.messageIds.empty() && minId && int(state->messages.size()) < state->limit) {
						(*fetchNext)(minId);
					} else {
						state->limit = static_cast<int>(state->messages.size());
						(*fetchNext)(MsgId(0));
					}
				}).fail([=](const MTP::Error &err) {
					state->running = false;
					_statusLabel->setText(QString("Ошибка загрузки истории: %1").arg(err.type()));
				}).send();
			};

			(*fetchNext)(MsgId(0));
		});
	}

	not_null<PeerData*> _peer;
	object_ptr<Ui::ScrollArea> _scroll;
	QPointer<Ui::VerticalLayout> _content;
	QPointer<Ui::FlatLabel> _statusLabel;
	QPointer<Ui::InputField> _keyInput;
	QPointer<Ui::RpWidget> _chartsRow;
	QPointer<DonutBalanceWidget> _donut;
	QPointer<TopPhrasesWidget> _phrases;
	QPointer<Ui::RpWidget> _barsRow;
	QPointer<ActivityBarsWidget> _hourBars;
	QPointer<ActivityBarsWidget> _weekBars;
	QPointer<Ui::RpWidget> _aiCardsRow;
	QPointer<AiTextCard> _cardPersonality;
	QPointer<AiTextCard> _cardPartner;
	QPointer<AiTextCard> _cardDynamics;
};

inline object_ptr<Window::SectionWidget> ChatAiSectionMemento::createWidget(
		QWidget *parent,
		not_null<Window::SessionController*> controller,
		Window::Column column,
		const QRect &) {
	if (column == Window::Column::Third) {
		return nullptr;
	}
	return object_ptr<ChatAiSectionWidget>(parent, controller, _peer);
}

inline void ShowChatAiAnalysisBox(
		not_null<Window::SessionController*> controller,
		not_null<PeerData*> peer) {
	if (const auto window = controller->session().tryResolveWindow()) {
		window->showSection(std::make_shared<ChatAiSectionMemento>(peer));
	}
}

} // namespace Ayu
