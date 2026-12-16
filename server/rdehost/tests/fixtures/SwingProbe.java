// SPDX-License-Identifier: Apache-2.0
import java.awt.BorderLayout;
import javax.swing.BorderFactory;
import javax.swing.JButton;
import javax.swing.JFrame;
import javax.swing.JPanel;
import javax.swing.JTextField;
import javax.swing.SwingUtilities;
import javax.swing.event.DocumentEvent;
import javax.swing.event.DocumentListener;

/** Real Swing input fixture for Xwayland acceptance checks. */
public final class SwingProbe {
    public static void main(String[] args) {
        SwingUtilities.invokeLater(() -> {
            JFrame frame = new JFrame("RMDE Swing input");
            frame.setDefaultCloseOperation(JFrame.EXIT_ON_CLOSE);
            JPanel panel = new JPanel(new BorderLayout(8, 8));
            panel.setBorder(BorderFactory.createEmptyBorder(16, 16, 16, 16));

            JButton button = new JButton("Clicks: 0");
            int[] clicks = {0};
            button.addActionListener(event -> {
                button.setText("Clicks: " + ++clicks[0]);
                System.out.println("clicks=" + clicks[0]);
            });

            JTextField text = new JTextField(30);
            text.getDocument().addDocumentListener(new DocumentListener() {
                private void changed() {
                    System.out.println("text=" + text.getText());
                }
                public void insertUpdate(DocumentEvent event) { changed(); }
                public void removeUpdate(DocumentEvent event) { changed(); }
                public void changedUpdate(DocumentEvent event) { changed(); }
            });
            panel.add(button, BorderLayout.NORTH);
            panel.add(text, BorderLayout.CENTER);
            frame.setContentPane(panel);
            frame.pack();
            frame.setVisible(true);
            text.requestFocusInWindow();
        });
    }
}
