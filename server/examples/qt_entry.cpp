// SPDX-License-Identifier: Apache-2.0
// Real Qt 5/6 keyboard fixture; no input-method daemon is required.
#include <QApplication>
#include <QLineEdit>
#include <cstdio>

int main(int argc, char **argv) {
    QApplication app(argc, argv);
    QLineEdit entry;
    entry.setWindowTitle(QString("Qt Entry ") + qVersion());
    entry.resize(480, 120);
    QObject::connect(&entry, &QLineEdit::textChanged, [](const QString &text) {
        std::fprintf(stderr, "QT_ENTRY %s\n", text.toUtf8().constData());
    });
    entry.show();
    entry.setFocus();
    return app.exec();
}
