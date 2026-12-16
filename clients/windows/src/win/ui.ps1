# Freefall's own windows: the approval card (-Mode ask) and the settings (-Mode settings).
# Exit code in ask mode: 10 Allow, 11 Allow all, anything else No.
param([string]$Mode, [string]$File, [switch]$SelfTest, [string]$Click)
Add-Type -AssemblyName PresentationFramework
$cfg = @{ allow_all = 'true'; indicator = 'true'; opacity = '95' }
if (Test-Path $File) { foreach ($l in Get-Content $File) { $k, $v = $l -split '=', 2; if ($v) { $cfg[$k.Trim()] = $v.Trim() } } }
$head = @'
<Window xmlns="http://schemas.microsoft.com/winfx/2006/xaml/presentation" xmlns:x="http://schemas.microsoft.com/winfx/2006/xaml"
 WindowStyle="None" AllowsTransparency="True" Background="Transparent" Topmost="True" ResizeMode="NoResize"
 SizeToContent="WidthAndHeight" WindowStartupLocation="CenterScreen" FontFamily="Segoe UI Variable Text, Segoe UI" Title="TITLE">
 <Window.Resources>
  <Style TargetType="Button">
   <Setter Property="Foreground" Value="#FFF4EA"/><Setter Property="Background" Value="#332E3D"/>
   <Setter Property="FontSize" Value="14"/><Setter Property="FontWeight" Value="SemiBold"/><Setter Property="Cursor" Value="Hand"/>
   <Setter Property="Template"><Setter.Value><ControlTemplate TargetType="Button">
    <Border x:Name="b" Background="{TemplateBinding Background}" CornerRadius="12" Padding="20,11">
     <ContentPresenter HorizontalAlignment="Center"/></Border>
    <ControlTemplate.Triggers><Trigger Property="IsMouseOver" Value="True"><Setter TargetName="b" Property="Opacity" Value="0.82"/></Trigger></ControlTemplate.Triggers>
   </ControlTemplate></Setter.Value></Setter>
  </Style>
  <Style TargetType="CheckBox">
   <Setter Property="Cursor" Value="Hand"/><Setter Property="Margin" Value="0,9"/>
   <Setter Property="Template"><Setter.Value><ControlTemplate TargetType="CheckBox">
    <DockPanel Background="Transparent">
     <Border x:Name="t" DockPanel.Dock="Right" Width="44" Height="25" CornerRadius="12.5" Background="#453E52">
      <Ellipse x:Name="k" Width="19" Height="19" Margin="3" Fill="#FFF4EA" HorizontalAlignment="Left"/></Border>
     <TextBlock Text="{TemplateBinding Content}" Foreground="#FFF4EA" FontSize="14" VerticalAlignment="Center"/></DockPanel>
    <ControlTemplate.Triggers><Trigger Property="IsChecked" Value="True">
     <Setter TargetName="t" Property="Background" Value="#F25C3B"/><Setter TargetName="k" Property="HorizontalAlignment" Value="Right"/>
    </Trigger></ControlTemplate.Triggers>
   </ControlTemplate></Setter.Value></Setter>
  </Style>
 </Window.Resources>
 <Border x:Name="card" Margin="24" Padding="26" Width="400" CornerRadius="22" Background="#F524202B" BorderBrush="#33FFA05C" BorderThickness="1">
  <Border.Effect><DropShadowEffect BlurRadius="28" ShadowDepth="6" Opacity="0.5"/></Border.Effect>
  <StackPanel>
'@
$tail = '</StackPanel></Border></Window>'
if ($Mode -eq 'settings') {
  $body = @'
   <TextBlock Text="Freefall settings" Foreground="#FFF4EA" FontSize="21" FontWeight="SemiBold" Margin="0,0,0,14"/>
   <CheckBox x:Name="all" Content="Allow all actions without asking"/>
   <CheckBox x:Name="ind" Content="Show the Freefall indicator on top"/>
   <DockPanel Margin="0,14,0,6"><TextBlock x:Name="pct" DockPanel.Dock="Right" Foreground="#A79DB5"/><TextBlock Text="Indicator opacity" Foreground="#FFF4EA" FontSize="14"/></DockPanel>
   <Slider x:Name="op" Minimum="20" Maximum="100" IsSnapToTickEnabled="True" TickFrequency="5"/>
   <UniformGrid Columns="2" Margin="-5,22,-5,0"><Button x:Name="no" Content="Cancel" Margin="5" IsCancel="True"/><Button x:Name="ok" Content="Save" Margin="5" Background="#F25C3B"/></UniformGrid>
'@
  $title = 'Freefall settings'
} else {
  $body = @'
   <TextBlock Text="Freefall wants to" Foreground="#A79DB5" FontSize="13"/>
   <TextBlock x:Name="what" Foreground="#FFF4EA" FontSize="20" FontWeight="SemiBold" TextWrapping="Wrap" Margin="0,4,0,22" MaxHeight="160"/>
   <Button x:Name="ok" Content="Allow" Background="#F25C3B" Margin="0,0,0,9"/>
   <Button x:Name="all" Content="Allow all for this task" Margin="0,0,0,9"/>
   <Button x:Name="no" Content="Don't allow" Background="Transparent" Foreground="#A79DB5" IsCancel="True" IsDefault="True"/>
'@
  $title = 'Freefall - allow this?'
}
$w = [Windows.Markup.XamlReader]::Parse($head.Replace('TITLE', $title) + $body + $tail)
$script:code = 0
function El($n) { $w.FindName($n) }
(El card).Add_MouseLeftButtonDown({ try { $w.DragMove() } catch {} })
(El no).Add_Click({ $w.Close() })
if ($Mode -eq 'settings') {
  (El all).IsChecked = $cfg.allow_all -eq 'true'
  (El ind).IsChecked = $cfg.indicator -eq 'true'
  (El op).Add_ValueChanged({ (El pct).Text = "$([int](El op).Value)%" })
  (El op).Value = [int]$cfg.opacity; (El pct).Text = "$([int](El op).Value)%"
  (El ok).Add_Click({
    New-Item -ItemType Directory -Force (Split-Path $File) | Out-Null
    Set-Content $File @("allow_all=$("$((El all).IsChecked)".ToLower())", "indicator=$("$((El ind).IsChecked)".ToLower())", "opacity=$([int](El op).Value)")
    $w.Close() })
} else {
  (El what).Text = $env:FREEFALL_ASK
  (El ok).Add_Click({ $script:code = 10; $w.Close() })
  (El all).Add_Click({ $script:code = 11; $w.Close() })
}
if ($Click) {
  $t = New-Object Windows.Threading.DispatcherTimer; $t.Interval = [TimeSpan]::FromSeconds(1.5)
  $t.Add_Tick({ $t.Stop()
    if ($SelfTest) {
      $r = New-Object Windows.Media.Imaging.RenderTargetBitmap ([int]$w.ActualWidth), ([int]$w.ActualHeight), 96, 96, ([Windows.Media.PixelFormats]::Pbgra32)
      $r.Render($w.Content); $e = New-Object Windows.Media.Imaging.PngBitmapEncoder
      $e.Frames.Add([Windows.Media.Imaging.BitmapFrame]::Create($r))
      $s = [IO.File]::Create("$env:FREEFALL_SHOT"); $e.Save($s); $s.Close() }
    (El $Click).RaiseEvent((New-Object Windows.RoutedEventArgs ([Windows.Controls.Primitives.ButtonBase]::ClickEvent))) })
  $t.Start()
}
[void]$w.ShowDialog()
exit $script:code
