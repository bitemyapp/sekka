# A real Qt 6 application in an Aizome session opens files and folders through
# Hako's portal chooser (org.aizome.FileChooser), and forcing
# QT_QPA_PLATFORMTHEME=gtk3 does not abort on missing GSettings schemas.
{
  pkgs,
  self,
  package ? null,
}:
let
  qtProbe =
    pkgs.runCommand "aizome-qt-file-chooser-probe"
      {
        nativeBuildInputs = [
          pkgs.stdenv.cc
          pkgs.pkg-config
          pkgs.qt6.wrapQtAppsHook
        ];
        buildInputs = [
          pkgs.qt6.qtbase
          pkgs.qt6.qtwayland
        ];
      }
      ''
        mkdir -p "$out/bin"
        cat > probe.cpp <<'CPP'
        #include <QApplication>
        #include <QFileDialog>
        #include <QFile>
        #include <QGuiApplication>
        #include <QMainWindow>
        #include <QStyleHints>
        #include <QTextStream>
        #include <QTimer>

        int main(int argc, char *argv[]) {
          QApplication app(argc, argv);
          if (argc < 4) {
            return 2;
          }
          const QString mode = QString::fromLocal8Bit(argv[1]);
          const QString dir = QString::fromLocal8Bit(argv[2]);
          const QString outPath = QString::fromLocal8Bit(argv[3]);

          QMainWindow window;
          window.setWindowTitle(QStringLiteral("Qt Chooser Probe"));
          window.resize(480, 320);
          window.show();

          QTimer::singleShot(350, &window, [&]() {
            QString result;
            if (mode == QStringLiteral("open")) {
              result = QFileDialog::getOpenFileName(&window, QStringLiteral("Probe Open"), dir);
            } else if (mode == QStringLiteral("folder")) {
              result = QFileDialog::getExistingDirectory(&window, QStringLiteral("Probe Folder"), dir);
            } else if (mode == QStringLiteral("scheme")) {
              switch (QGuiApplication::styleHints()->colorScheme()) {
                case Qt::ColorScheme::Dark:
                  result = QStringLiteral("dark");
                  break;
                case Qt::ColorScheme::Light:
                  result = QStringLiteral("light");
                  break;
                case Qt::ColorScheme::Unknown:
                  result = QStringLiteral("unknown");
                  break;
              }
            } else {
              app.exit(2);
              return;
            }
            QFile out(outPath);
            if (!out.open(QIODevice::WriteOnly | QIODevice::Truncate | QIODevice::Text)) {
              app.exit(3);
              return;
            }
            QTextStream(&out) << result << "\n";
            app.exit(0);
          });
          return app.exec();
        }
        CPP
        c++ -std=c++17 -O2 -fPIC probe.cpp -o "$out/bin/qt-file-chooser-probe" \
          $(pkg-config --cflags --libs Qt6Widgets)
        wrapQtApp "$out/bin/qt-file-chooser-probe"
      '';
in
pkgs.testers.runNixOSTest {
  name = "aizome-qt-file-chooser";
  globalTimeout = 420;
  nodes.machine =
    { lib, ... }:
    {
      imports = [ self.nixosModules.default ];
      programs.aizome.enable = true;
      programs.aizome.package = lib.mkIf (package != null) package;
      environment.systemPackages = [ qtProbe ];
      users.users.alice = {
        isNormalUser = true;
        uid = 1000;
        password = "test-only";
      };
      services.greetd = {
        enable = true;
        settings.initial_session = {
          user = "alice";
          command = "/run/current-system/sw/bin/aizome-session";
        };
        settings.default_session.command = "${pkgs.greetd}/bin/agreety --cmd /run/current-system/sw/bin/aizome-session";
      };
      virtualisation = {
        memorySize = 4096;
        cores = 4;
        resolution = {
          x = 1280;
          y = 800;
        };
        qemu.options = [
          "-vga none"
          "-device virtio-gpu-pci,xres=1280,yres=800"
        ];
      };
    };
  testScript = builtins.readFile ./vm-qt-file-chooser-test.py;
}
