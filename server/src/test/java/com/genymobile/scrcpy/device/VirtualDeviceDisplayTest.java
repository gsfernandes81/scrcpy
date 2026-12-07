package com.genymobile.scrcpy.device;

import org.junit.Assert;
import org.junit.Test;

public class VirtualDeviceDisplayTest {

    @Test
    public void testParseAssociationIdColumns() {
        String output = "com.example.watch 11:22:33:44:55:66 3\n"
                + "com.android.shell 02:63:72:63:70:79 7\n";
        Assert.assertEquals(7, VirtualDeviceDisplay.parseAssociationId(output));
    }

    @Test
    public void testParseAssociationIdFields() {
        String output = "AssociationInfo{mId=12, mUserId=0, mPackageName='com.android.shell', mDeviceMacAddress=02:63:72:63:70:79}\n";
        Assert.assertEquals(12, VirtualDeviceDisplay.parseAssociationId(output));
    }

    @Test
    public void testParseAssociationIdUppercaseMac() {
        Assert.assertEquals(4, VirtualDeviceDisplay.parseAssociationId("com.android.shell 02:63:72:63:70:79 4"));
        Assert.assertEquals(5, VirtualDeviceDisplay.parseAssociationId("com.android.shell 02:63:72:63:70:79".toUpperCase() + " 5"));
    }

    @Test
    public void testParseAssociationIdMissing() {
        Assert.assertEquals(-1, VirtualDeviceDisplay.parseAssociationId("com.example.watch 11:22:33:44:55:66 3\n"));
        Assert.assertEquals(-1, VirtualDeviceDisplay.parseAssociationId(""));
    }
}
